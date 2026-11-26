// Task window frame: the sidebar beside the screen. New task and Teams, the task
// list by folder with No folder last, and the usage gauges at the bottom.
import { Fragment } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { capitalized, clock, countdown, observedAt, spanLabel, stamp, usageAge, usageStale, usageWindowLabel } from "../app/format";
import { AppModel, providers, type AppState, type SidebarNote } from "../app/model";
import { Store, useStore, useStoreKeys } from "../app/store";
import { groupRows, shownTasks, sidebarGroups, stepFrom, TASK_KEYS } from "../app/taskOrder";
import { rowTitle } from "../app/text";
import { callByEntry } from "../app/directChat";
import type { TaskView } from "../app/taskView";
import { native } from "../native/host";
import type { ProviderUsage, RunningRoleData, TaskRow, TaskStatus } from "../native/types";
import { Button, CopyButton, Glyph, Icon, ProblemMark, ProviderMark, providerTint, Spinner, TurnDot, UsageRefreshButton, useNow, type GlyphKind } from "../ui/common";
import { showMenu } from "../ui/menu";
import { openChooser, type Choice, type ChoiceSection } from "../ui/Chooser";
import { followRowDrag, type Side } from "./rowDrag";
import { confirm } from "../ui/Modal";
import { RoleTile } from "../ui/RoleTile";
import { UsageCells, usageOver } from "../ui/UsageCells";
import { TeamTile } from "../ui/Who";
import { composingKey } from "../ui/sendsOnReturn";
import { tipped } from "../ui/tips";
import { ConnectionProblemLine } from "../ui/ConnectionProblemLine";

// The sidebar's remembered choices, kept in user defaults under the native
// app's keys: when each finished task was last seen, and folded groups.
// Nothing is marked seen until they are read, so a mark never overwrites them.
const remembered = new Store<{ seen: Record<string, number>; folded: readonly string[]; loaded: boolean }>(
  { seen: {}, folded: [], loaded: false });
export async function loadSidebarChoices(): Promise<void> {
  const parse = <T,>(text: string | null, fallback: T): T => {
    try {
      return text ? (JSON.parse(text) as T) : fallback;
    } catch {
      return fallback;
    }
  };
  const [seen, folded] = await Promise.all([native.defaultsGet("seenActivity"), native.defaultsGet("foldedGroups")]);
  remembered.set({ seen: parse(seen, {}), folded: parse(folded, []), loaded: true });
}
function markSeen(task: TaskRow): void {
  const activity = task.last_activity_ms ?? 0;
  if (!remembered.state.loaded || remembered.state.seen[String(task.id)] === activity) return;
  const seen = { ...remembered.state.seen, [String(task.id)]: activity };
  remembered.set({ seen });
  void native.defaultsSet("seenActivity", JSON.stringify(seen));
}
function toggleFold(id: string): void {
  const folded = remembered.state.folded.includes(id)
    ? remembered.state.folded.filter((group) => group !== id)
    : [...remembered.state.folded, id];
  remembered.set({ folded });
  void native.defaultsSet("foldedGroups", JSON.stringify(folded));
}

// ⌥-click or Open in Split View puts the task in the right pane.
function openTask(model: AppModel, task: TaskRow, split = false): void {
  if (split) model.openInSplit(task.id, !task.prepared);
  else model.openTask(task.id, !task.prepared);
}
function dropTask(model: AppModel, task: TaskRow, side: Side): void {
  model.dropTask(task.id, side, !task.prepared);
}
// ⌘1–9: the nth task the sidebar shows.
export function openShownTask(model: AppModel, index: number): void {
  const task = shownTasks(model.taskRows(), remembered.state.folded, openTasks(model.store.state))[index];
  if (task) openTask(model, task);
}

// ⇧⌘[ and ⇧⌘]: the previous or next task the sidebar shows.
export function stepTask(model: AppModel, step: 1 | -1): void {
  const state = model.store.state;
  const order = shownTasks(model.taskRows(), remembered.state.folded, openTasks(state));
  const task = stepFrom(order, state.screen === "work" ? state.selected : null, step);
  if (task) openTask(model, task);
}

// The tasks that need the user, as the Dock badge counts them across every
// page: loaded ones in the sidebar's order, folded groups included, then the
// rest. `keep` stays in the order whatever it shows, so stepping starts after it.
function needingYou(model: AppModel, state = model.store.state, keep: number | null = null): { id: number }[] {
  const waiting = new Set((state.home?.notification_tasks ?? []).filter((task) => waits(task.status)).map((task) => task.id));
  const loaded = sidebarGroups(model.taskRows(state)).flatMap((g) => g.members.map((task) => task.id));
  const later = [...waiting].filter((id) => !loaded.includes(id));
  return [...loaded.filter((id) => waiting.has(id) || id === keep), ...later].map((id) => ({ id }));
}

// ⌥⌘] and Needs you: the next task that needs the user after the one shown.
export function nextTaskNeedingYou(model: AppModel): void {
  const state = model.store.state;
  const current = state.screen === "work" ? state.selected : null;
  const next = stepFrom(needingYou(model, state, current), current, 1);
  if (next && next.id !== current) model.openTask(next.id, !(model.taskRow(next.id)?.prepared ?? true));
}

// ⌘K: any loaded task by name; the ones that need the user first, then each
// folder in the sidebar's order.
export function goToTask(model: AppModel): void {
  const state = model.store.state;
  const current = state.screen === "work" ? state.selected : null;
  const choice = (task: TaskRow, where?: string): Choice => ({
    id: String(task.id), title: rowTitle(task), detail: where, selected: task.id === current,
    leading: <TaskTile task={task} size={16} />, trailing: <span class="status-icon"><StatusIcon status={task.status} /></span>,
    pick: () => openTask(model, task),
  });
  const needed: Choice[] = [];
  const folders: ChoiceSection[] = [];
  for (const g of sidebarGroups(model.taskRows())) {
    const name = folderName(model, g.project);
    const rest: Choice[] = [];
    for (const task of g.members) {
      if (waits(task.status)) needed.push(choice(task, name));
      else rest.push(choice(task));
    }
    if (rest.length > 0) folders.push({ title: name, choices: rest });
  }
  openChooser({
    width: 480, filter: true, filterPrompt: "Go to task", emptyMessage: "No tasks",
    sections: needed.length > 0 ? [{ title: "Needs you", choices: needed }, ...folders] : folders,
  });
}

// A group's name: its folder's, or No folder.
function folderName(model: AppModel, project: string | null): string {
  return project === null ? "No folder" : model.projectName(project);
}

// Who works on a task: a role's tile when it works alone, else the team glyph.
function TaskTile({ task, size }: { task: TaskRow; size: number }) {
  return task.alone ? <RoleTile symbol={task.alone.symbol} size={size} /> : <TeamTile size={size} />;
}

// Product decision: a task archived from its row, or started from the floating
// New task, leaves a line above Usage for 8 seconds with Undo or Open; a rule
// along its top drains over that time, so the line shows how long the button
// stays. The newest line replaces the one before. Reduce Motion keeps the rule still.
const NOTE_MS = 8000;
const NOTES = {
  archived: { verb: "Archived", action: "Undo", run: (model: AppModel, id: number) => model.archiveTask(id, false) },
  started: { verb: "Started", action: "Open", run: (model: AppModel, id: number) => model.openTask(id) },
} as const;
function NoteLine({ model, note }: { model: AppModel; note: SidebarNote }) {
  const gone = () => { if (model.store.state.note === note) model.setNote(null); };
  // Once per note: its key gives each one its own line and time.
  useEffect(() => { const timer = setTimeout(gone, NOTE_MS); return () => clearTimeout(timer); }, []);
  const kind = NOTES[note.kind];
  return (
    <div class="sidebar-note">
      <span class="sidebar-note-time" style={{ animationDuration: `${NOTE_MS}ms` }} />
      <span class="sidebar-note-text">{kind.verb} <span class="sidebar-note-name">{note.name}</span></span>
      <Button tactile="ghost" class="sidebar-note-button" onClick={() => { kind.run(model, note.id); gone(); }}>{kind.action}</Button>
    </div>
  );
}

// Product decision: holding ⌘ alone for 400ms puts ⌘1–9 at the end of the
// rows they open, in the status mark's place; any other key, letting go or
// leaving the window takes them away, so shortcuts like ⌘C never flash them.
const HOLD_MS = 400;
const keyName = (at: number) => at >= 0 ? `⌘${at + 1}` : undefined;
function useCommandHeld(): boolean {
  const [held, setHeld] = useState(false);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => { clearTimeout(timer); setHeld(false); };
    const down = (event: KeyboardEvent) => {
      if (event.key !== "Meta" || event.shiftKey || event.altKey || event.ctrlKey) return clear();
      clearTimeout(timer);
      timer = setTimeout(() => setHeld(true), HOLD_MS);
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", clear);
    window.addEventListener("blur", clear);
    return () => {
      clear();
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", clear);
      window.removeEventListener("blur", clear);
    };
  }, []);
  return held;
}

// The tasks open in the window's panes, which a folded group still shows.
// Unlike AppModel.showing, a hidden window keeps them, so ⌘1–9 hold still.
function openTasks(state: Pick<AppState, "screen" | "panes">): number[] {
  return state.screen === "work" ? state.panes.map((pane) => pane.id) : [];
}

// What the sidebar and the model helpers it calls (taskRows,
// refreshingUsage) read; typing in a message box redraws none of it.
const SIDEBAR_KEYS = [
  "busy", "closing", "home", "older", "opened", "screen", "selected", "panes", "creation",
  "workspaceRetry", "usageAsked", "note", "focus", "connectionAsked", "visible",
] as const;

// Product decision: a fixed 232pt sidebar with 10pt sides; no collapse or search field (⌘K finds a task).
export function Sidebar({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, SIDEBAR_KEYS);
  const working = s.home?.working_roles ?? {};
  const focusedPane = s.screen === "work" ? s.panes[s.focus] ?? null : null;
  const { seen, folded, loaded } = useStore(remembered, (state) => state);
  const groups = sidebarGroups(model.taskRows(s));
  // The Go menu names ⌘1–9 after the tasks shown here, told again only on a change.
  const open = openTasks(s);
  const rows = (id: string, members: readonly TaskRow[]) => groupRows(members, folded.includes(id), open);
  const keys = groups.flatMap((g) => rows(g.id, g.members)).slice(0, TASK_KEYS);
  const keyed = JSON.stringify(keys.map(rowTitle));
  const held = useCommandHeld();
  useEffect(() => void native.setTaskTitles(JSON.parse(keyed) as string[]), [keyed]);
  const newTaskOpen = model.newTaskOpen(s);
  // Product decision: a row under Teams counts the tasks that need the user
  // and steps through them, so a waiting task is found without moving any row.
  // It shows only while one waits.
  const needed = needingYou(model, s).length;
  // In split view both tasks look selected; the focused pane's row is stronger.
  const shown = new Set(s.panes.map((pane) => pane.id));
  const unread = (task: TaskRow) => !shown.has(task.id) && task.status?.kind === "done"
    && (task.last_activity_ms ?? 0) > (seen[String(task.id)] ?? 0);
  // A finish the window shows is read, however the task was opened (the
  // sidebar, a notification, a role row) and whether it finished before or while shown.
  const showing = new Set(model.showing(s));
  const read = groups.flatMap((g) => g.members).filter((task) => showing.has(task.id) && task.status?.kind === "done");
  const readKey = read.map((task) => `${task.id}:${task.last_activity_ms ?? 0}`).join();
  useEffect(() => read.forEach(markSeen), [readKey, loaded]);
  const group = (name: string, id: string, label: string, add: () => void, members: TaskRow[], project: string | null = null) => {
    const closed = folded.includes(id);
    const visible = rows(id, members);
    const missing = project !== null && model.folderMissing(project, s) ? {
      locate: () => void model.locateProject(project),
      remove: s.home?.projects.includes(project) ? () => model.removeProject(project) : null,
    } : null;
    return (
      <div key={id}>
        <GroupHeader name={name} folded={closed} mark={closed ? urgent(members.filter((task) => !visible.includes(task))) : null}
          newLabel={label} add={add} fold={() => toggleFold(id)} missing={missing} />
        {visible.map((task) => {
          const roles = working[task.id];
          return (
            <Fragment key={task.id}>
              <TaskRowView
                task={task}
                selected={s.screen === "work" && s.selected === task.id}
                shown={s.screen === "work" && s.selected !== task.id && shown.has(task.id)}
                shortcut={held ? keyName(keys.indexOf(task)) : undefined}
                unread={unread(task)}
                disabled={s.closing || s.busy}
                open={(split) => openTask(model, task, split)}
                drop={(side) => dropTask(model, task, side)}
                rename={(title) => model.renameTask(task.id, title)}
                archive={() => {
                  model.archiveTask(task.id);
                  model.setNote({ kind: "archived", id: task.id, name: rowTitle(task) });
                }}
                trash={() => confirmTrash(model, task.id)}
              />
              {roles ? (
                focusedPane?.id === task.id ? (
                  <FocusedWorkingRoles pane={focusedPane} roles={roles} disabled={s.closing || s.busy}
                    open={(attempt) => model.openTaskCall(task.id, attempt)} />
                ) : (
                  <WorkingRoles model={model} shown={null} roles={roles} disabled={s.closing || s.busy}
                    open={(attempt) => model.openTaskCall(task.id, attempt)} />
                )
              ) : null}
            </Fragment>
          );
        })}
      </div>
    );
  };
  const usage = model.activeUsage(s);
  return (
    <nav class="sidebar" onKeyDown={stepRows}>
      <div class="sidebar-lights">
        <Button
          tactile="ghost"
          class={`sidebar-gear${s.screen === "settings" ? " on" : ""}`}
          tip="Settings, ⌘,"
          aria-label="Settings"
          onClick={() => model.setScreen("settings")}
        >
          <Icon name="gear" size={13} />
        </Button>
      </div>
      <NavRow glyph="plus" title="New task" shortcut="⌘N" selected={newTaskOpen}
        disabled={!s.opened || s.closing} action={() => model.startNewTask()} />
      <NavRow glyph="people" title="Teams" selected={s.screen === "teams"} action={() => model.setScreen("teams")} />
      {needed > 0 ? (
        <Button class="nav-row needs-you" disabled={s.closing || s.busy} onClick={() => nextTaskNeedingYou(model)}
          tip="Next task that needs you, ⌥⌘]" aria-label={`Needs you, ${needed} waiting`}>
          <span class="nav-glyph"><TurnDot /></span>
          <span class="nav-title">Needs you</span>
          <span class="spacer" />
          <span class="nav-key">{needed}</span>
        </Button>
      ) : null}
      <div class="sidebar-list">
        {groups.map(({ id, project, members }) => project === null
          ? group(folderName(model, project), id, "New task with no folder", () => model.startNewTask(""), members)
          : group(folderName(model, project), id, `New task in ${folderName(model, project)}`,
            () => model.startNewTask(project), members, project))}
        {/* Older tasks load once the end of the list comes into view. */}
        {(s.older.pages === 0 && s.home?.next_before != null) || s.older.more
          ? <OlderLoader key={s.older.pages} loading={s.older.loading} load={() => model.loadOlderTasks()} />
          : null}
      </div>
      {s.note ? <NoteLine key={`${s.note.kind}-${s.note.id}`} model={model} note={s.note} /> : null}
      {usage.length > 0 ? <UsageMeters model={model} usage={usage} /> : null}
    </nav>
  );
}

// ↑ and ↓ move between the rows, folder headers included, and Home and End go
// to the first and last, as in a macOS sidebar; Tab still reaches each button.
const ROW_KEYS = new Set(["ArrowDown", "ArrowUp", "Home", "End"]);
function stepRows(event: KeyboardEvent): void {
  if (!ROW_KEYS.has(event.key) || event.altKey || event.metaKey || event.ctrlKey) return;
  const sidebar = event.currentTarget as HTMLElement;
  const rows = [...sidebar.querySelectorAll<HTMLElement>(".nav-row:not(:disabled), .group-fold, .task-row:not(:disabled), .task-role:not(:disabled)")];
  const at = rows.indexOf(document.activeElement as HTMLElement);
  if (at < 0) return;
  event.preventDefault();
  const last = rows.length - 1;
  const to = event.key === "Home" ? 0 : event.key === "End" ? last
    : Math.min(Math.max(at + (event.key === "ArrowDown" ? 1 : -1), 0), last);
  // Focus scrolls the row into view.
  rows[to]?.focus();
}

function NavRow({ glyph, title, shortcut, selected, disabled, action }: {
  glyph: GlyphKind; title: string; shortcut?: string; selected: boolean; disabled?: boolean; action: () => void;
}) {
  return (
    <Button class={`nav-row${selected ? " selected" : ""}`} disabled={disabled} onClick={action} aria-current={selected ? "page" : undefined}>
      <span class="nav-glyph"><Glyph kind={glyph} /></span>
      <span class="nav-title">{title}</span>
      <span class="spacer" />
      {shortcut ? <span class="nav-key">{shortcut}</span> : null}
    </Button>
  );
}

// A folded group's most urgent mark: the triangle if a task stopped on an
// error, else the dot if one waits for the user, else the arc if one runs, so
// folding never hides a question or a failure behind a newer task.
function urgent(members: readonly TaskRow[]): TaskStatus | null {
  return (members.find((task) => failed(task.status)) ?? members.find((task) => waits(task.status))
    ?? members.find((task) => runs(task.status)))?.status ?? null;
}

// A folder or No folder: fold its rows, or start another task in it. Folded,
// it carries its rows' most urgent mark where a row's mark sits.
//
// Product decision: a folder that is gone shows a red folder in place of the
// add button, since no task can start there; a folded group's mark stays
// beside it. The shape keeps it apart from a failed task's triangle below. The mark and a right-click on the
// header open Locate Folder… and, while New task lists the folder, Remove from
// Folder List. Its tasks stay under it either way.
function GroupHeader({ name, folded, mark, newLabel, add, fold, missing }: {
  name: string; folded: boolean; mark: TaskStatus | null; newLabel: string; add: () => void; fold: () => void;
  missing: { locate: () => void; remove: (() => void) | null } | null;
}) {
  const menu = missing ? (event: MouseEvent) => {
    event.stopPropagation();
    showMenu(event, [
      { title: "Locate Folder…", run: missing.locate },
      ...(missing.remove ? [{ title: "Remove from Folder List", run: missing.remove }] : []),
    ]);
  } : undefined;
  return (
    <div class="group-header" onContextMenu={menu}>
      <button type="button" class="group-fold" onClick={fold}
        aria-label={`${name}, ${folded ? "collapsed" : "expanded"}${mark ? `, ${statusLabel(mark)}` : ""}`}>
        <span class={`group-chevron${folded ? " folded" : ""}`}><Icon name="chevronDown" size={8} /></span>
        <span class="group-name">{name}</span>
      </button>
      {missing ? (mark ? <span class="status-icon"><StatusIcon status={mark} /></span> : null) : (
        <span class="group-end">
          {mark ? <span class="status-icon"><StatusIcon status={mark} /></span> : null}
          <Button tactile="ghost" class="group-add" tip={newLabel} aria-label={newLabel} onClick={add}>
            <Icon name="plus" size={11} />
          </Button>
        </span>
      )}
      {missing ? (
        <Button tactile="ghost" class="group-missing" tip="Folder not found" aria-label={`${name} folder not found`}
          aria-haspopup="menu" onClick={menu}>
          <Glyph kind="folder" size={12} />
        </Button>
      ) : null}
    </div>
  );
}

// One line: who works, the task's name and its one mark. The group glyph on a
// tile means a team or Auto, as on the who chip; a role's tile, the Lead's B
// included, means that role works alone. Bold means an unread finish.
function TaskRowView({ task, selected, shown, shortcut, unread, disabled, open, drop, rename, archive, trash }: {
  task: TaskRow; selected: boolean; shown: boolean; shortcut?: string; unread: boolean; disabled: boolean;
  open: (split: boolean) => void; drop: (side: Side) => void; rename: (title: string) => void; archive: () => void; trash: () => void;
}) {
  const name = rowTitle(task);
  const [renaming, setRenaming] = useState(false);
  // The row's actions, in one system menu on right-click or the end of the row.
  const menu = (event: MouseEvent) => {
    event.stopPropagation();
    showMenu(event, [
      { title: "Open in Split View", run: () => open(true) },
      "separator",
      { title: "Rename", run: () => setRenaming(true) },
      { title: "Archive", run: archive },
      { title: "Move to Trash", run: trash },
    ]);
  };
  // A task opened from a key, a notification or the menu bar scrolls its row into view.
  const wrap = useRef<HTMLDivElement>(null);
  useEffect(() => { if (selected) wrap.current?.scrollIntoView({ block: "nearest" }); }, [selected]);
  if (renaming) {
    return (
      <div class="task-row-wrap" ref={wrap}>
        <div class="task-row selected">
          <TaskTile task={task} size={18} />
          <RenameField current={name} done={(title) => { setRenaming(false); if (title !== null) rename(title); }} />
        </div>
      </div>
    );
  }
  return (
    <div class="task-row-wrap" ref={wrap} onContextMenu={menu}>
      <Button
        class={`task-row${selected ? " selected" : ""}${shown ? " shown" : ""}${unread ? " unread" : ""}${task.title === null ? " provisional" : ""}`}
        disabled={disabled}
        onClick={(event: MouseEvent) => open(event.altKey)}
        // Dragged onto the left or right half of the task panes, the row opens there.
        onPointerDown={(event: PointerEvent) => { if (!disabled) followRowDrag(event, event.currentTarget as HTMLElement, name, drop); }}
        // Hover swaps the dot for the menu button, so the tip names why the task waits.
        tip={waits(task.status) || task.status?.kind === "waiting" ? statusLabel(task.status) : undefined}
        aria-label={`${name}, ${statusLabel(task.status)}${unread ? ", unread" : ""}`}
        aria-current={selected ? "page" : undefined}
      >
        <TaskTile task={task} size={18} />
        {/* A request line stands in, faded, until Lead names the task. */}
        <span class="task-name">{name}</span>
        {shortcut ? <span class="nav-key">{shortcut}</span> : <span class="status-icon"><StatusIcon status={task.status} /></span>}
      </Button>
      <Button tactile="ghost" class="task-menu" aria-label={`${name} menu`} onClick={menu}>
        <Icon name="ellipsis" size={11} />
      </Button>
    </div>
  );
}

// Product decision: each role at work in a running team task shows on a 24pt
// line under the task, starting where the task's name does: its working tile,
// its name and how long the call has run. A press opens the task with that
// call's tab, so the user sees who the Lead has working without opening it.
// The focused pane's task: the line whose call its role tab shows reads as the
// open one. The call is looked up again as the thread changes, as the tab does.
function FocusedWorkingRoles({ pane, ...rest }: {
  pane: TaskView; roles: readonly RunningRoleData[]; disabled: boolean; open: (attempt: number) => void;
}) {
  const entry = useStore(pane.panel, (p) => (p.open && p.tab === "role" ? p.role : null));
  const shown = useStore(pane.store, () => (entry === null ? null : callByEntry(pane, entry)?.attempt ?? null));
  return <WorkingRoles model={pane.app} shown={shown} {...rest} />;
}
function WorkingRoles({ model, shown, roles, disabled, open }: {
  model: AppModel; shown: number | null; roles: readonly RunningRoleData[]; disabled: boolean; open: (attempt: number) => void;
}) {
  return (
    <div class="task-roles">
      {roles.map((r) => {
        const name = r.role?.name ?? "Role";
        const current = r.attempt_id === shown;
        return (
          <Button key={r.attempt_id} class={`task-role${current ? " selected" : ""}`} disabled={disabled}
            onClick={() => open(r.attempt_id)} aria-current={current ? "true" : undefined} aria-label={`${name}, working`}>
            {r.role ? <RoleTile symbol={r.role.symbol} size={14} working /> : null}
            <span class="task-role-name">{name}</span>
            <RoleTime model={model} since={r.started_ms} />
          </Button>
        );
      })}
    </div>
  );
}
// Only the time ticks, and only while the window shows.
function RoleTime({ model, since }: { model: AppModel; since: number }) {
  const visible = useStore(model.store, (s) => s.visible);
  const now = useNow(1000, visible);
  return <span class="task-role-time">{clock(now - since)}</span>;
}

// Four states: an arc while work moves or waits for a usage reset on its own;
// the red triangle every error shows when the task stopped on one; one dot
// when it otherwise needs the user, whether a question, an approval or a stop;
// and nothing otherwise. A state change swaps
// the mark with a short ease; the first render does not.
export function StatusIcon({ status }: { status: TaskStatus | null }) {
  if (runs(status)) return <span class="mark-in" key="arc"><Spinner size={10.5} color="var(--quiet)" /></span>;
  if (failed(status)) return <span class="mark-in" key="error"><ProblemMark size={10} /></span>;
  return waits(status) ? <span class="mark-in" key="dot"><TurnDot /></span> : null;
}

// The states that show the arc: work moves, or resumes by itself after a
// usage reset, so it asks nothing of the user.
function runs(status: TaskStatus | null): boolean {
  return status?.kind === "running" || status?.kind === "stopping" || status?.kind === "waiting";
}

// The state that shows the triangle: the task stopped on an error.
function failed(status: TaskStatus | null): boolean {
  return status?.kind === "stopped" && status.reason === "error";
}

// The states that need the user: the dot, or the triangle for an error, which
// StatusIcon checks first. ⌥⌘], ⌘K, tips and folded groups count both, as the
// Dock badge does.
function waits(status: TaskStatus | null): boolean {
  return status?.kind === "response_needed" || status?.kind === "stopped";
}

export function statusLabel(status: TaskStatus | null): string {
  switch (status?.kind) {
    case "running": return "Running";
    case "stopping": return "Stopping";
    case "response_needed":
      switch (status.reason) {
        case "approval": return "Approval";
        case "question": return "Question";
        case "role_paused": return "Paused for you";
        case "limit": return "Limit choice";
        case "workspace_changed": return "Files changed";
        case "queued": return "Ready to run";
        case "stop_confirmation": case "recovery": return "Stop check";
        default: return "Needs response";
      }
    case "waiting": return "Waiting for reset";
    case "stopped": return status.reason === "error" ? "Stopped on an error" : "Stopped";
    case "done": return status.reason === "pull_request_open" ? "Done, PR open" : "Done";
    default: return "Unknown status";
  }
}

// The name in place of the row's, as Finder renames: Return or a click
// elsewhere saves, Escape cancels, and an empty or unchanged name keeps the old.
function RenameField({ current, done }: { current: string; done: (title: string | null) => void }) {
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => { field.current?.focus(); field.current?.select(); }, []);
  // Return saves and the field goes away, which blurs it; save only once.
  const finished = useRef(false);
  const finish = (title: string | null) => {
    if (finished.current) return;
    finished.current = true;
    done(title === null || title.trim() === "" || title.trim() === current ? null : title.trim());
  };
  return (
    <input
      class="task-rename"
      aria-label="Task name"
      value={current}
      ref={field}
      onBlur={(event) => finish(event.currentTarget.value)}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !composingKey(event)) finish(event.currentTarget.value);
        else if (event.key === "Escape") { event.stopPropagation(); finish(null); }
      }}
    />
  );
}

// A yes/no question; the task header and the sidebar row both move a task here.
export function confirmTrash(model: AppModel, id: number): void {
  // A task still being created is not listed and cannot be trashed yet.
  const row = model.taskRows().find((r) => r.id === id);
  if (!row) return;
  confirm("Move the task to Trash?", row.no_folder
    ? "A running task stops. It can be restored for 30 days."
    : "A running task stops. History and Bremen's worktrees can be restored for 30 days; your project folder stays as it is.",
  "Move to Trash", () => model.trashTask(id));
}

function OlderLoader({ loading, load }: { loading: boolean; load: () => void }) {
  const sentinel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const element = sentinel.current;
    if (!element) return;
    // Still in view after a page arrives, it asks for the next one.
    const observer = new IntersectionObserver((entries) => { if (entries.some((e) => e.isIntersecting)) load(); });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  return <div ref={sentinel} class="older-loader">{loading ? <Spinner size={10} color="var(--fog)" /> : null}</div>;
}

// ---- Usage -----------------------------------------------------------------

// Product decision: a figure appears only from 80% of a window, or over its cap.
const FIGURE_FROM = 80;
type Window = ProviderUsage["windows"][number];

// Each provider's shared windows as strands of one gauge, 5h over 7d, beside
// its name, and a model's own window, such as Fable's weekly allowance, beside
// its name on the next line. The figure names its window; the popover adds
// resets and caps.
function UsageMeters({ model, usage }: { model: AppModel; usage: ProviderUsage[] }) {
  const [open, setOpen] = useState(false);
  return (
    <div class="usage">
      <Button class="usage-button" tip="Usage" onClick={() => setOpen(!open)} aria-expanded={open}>
        {usage.map((reading) => {
          const shared = model.sharedWindows(reading);
          const own = reading.windows.filter((w) => w.scope != null && w.used_percent != null);
          return (
            // An old read fades instead of passing for the current value.
            <div key={`${reading.provider}/${reading.account}`} class="usage-provider"
              style={{ opacity: usageStale(observedAt(reading)) ? 0.45 : 1 }}>
              <div class="usage-line">
                <ProviderMark provider={reading.provider} size={7} />
                <span class="usage-name">{model.usageName(reading)}</span>
                {/* The account needs the user (signed out, an update): the amber dot of a
                    task waiting on them. Else a failed read: the popover says why. */}
                {model.accountProblem(reading.provider, reading.account) ? <TurnDot />
                  : model.usageReadHelp(reading) ? <ProblemMark /> : null}
              </div>
              {/* Empty spans keep each line's three grid cells when a gauge or figure is absent. */}
              {shared.length > 0 ? <Gauge model={model} usage={reading} windows={shared} /> : <span />}
              <span><Figure model={model} usage={reading} windows={shared} /></span>
              {own.map((window) => (
                <Fragment key={window.window}>
                  <div class="usage-line"><span class="usage-scope">{window.scope}</span></div>
                  <Gauge model={model} usage={reading} windows={[window]} />
                  <span><Figure model={model} usage={reading} windows={[window]} /></span>
                </Fragment>
              ))}
            </div>
          );
        })}
      </Button>
      {open ? <UsagePopover model={model} usage={usage} close={() => setOpen(false)} /> : null}
    </div>
  );
}

function over(model: AppModel, usage: ProviderUsage, window: Window): boolean {
  return usageOver(window.used_percent ?? null, model.cap(usage.provider, usage.account, window.window));
}

// A window's length alone, as "5h"; the name column names a model's own window.
function windowSpan(window: Window): string {
  return spanLabel(window.duration_minutes ?? null, window.window);
}

// The fullest window that is near its end, as "5h 86%"; red over the cap. Below
// that, nothing: the gauges already say how much is left.
function Figure({ model, usage, windows }: { model: AppModel; usage: ProviderUsage; windows: Window[] }) {
  const near = windows.filter((w) => (w.used_percent ?? 0) >= FIGURE_FROM || over(model, usage, w));
  const window = near.sort((a, b) => (b.used_percent ?? 0) - (a.used_percent ?? 0))[0];
  if (!window || window.used_percent == null) return null;
  return <span class={`usage-figure${over(model, usage, window) ? " over" : ""}`}>{windowSpan(window)} {Math.round(window.used_percent)}%</span>;
}

// One gauge per provider: a row of cells per window (UsageCells), shortest
// first and thinner. Product decision: every row lights at full strength, so
// the short window, usually the first to run out, reads as well as the long one.
function Gauge({ model, usage, windows, height = 5 }: {
  model: AppModel; usage: ProviderUsage; windows: Window[]; height?: number;
}) {
  const tint = providerTint(usage.provider);
  return (
    <div class="gauge">
      {windows.map((window, index) => (
        <UsageCells key={window.window} used={window.used_percent ?? null} tint={tint}
          cap={model.cap(usage.provider, usage.account, window.window)}
          height={index < windows.length - 1 ? Math.max(3.5, height - 1.5) : height} />
      ))}
    </div>
  );
}

// Every observed window per provider, with the saved ceiling and time to reset.
function UsagePopover({ model, usage, close }: { model: AppModel; usage: ProviderUsage[]; close: () => void }) {
  useNow(30_000);
  useEffect(() => {
    const outside = (event: MouseEvent) => {
      if (!(event.target as Element).closest(".usage")) close();
    };
    // Escape closes it, as a system popover does.
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") close();
    };
    window.addEventListener("mousedown", outside);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("mousedown", outside);
      window.removeEventListener("keydown", escape);
    };
  }, []);
  return (
    <div class="usage-popover">
      {usage.map((reading) => {
        const seenAt = observedAt(reading);
        const failure = model.usageReadHelp(reading);
        // An account that needs the user says so first; its read failing is the same story.
        const problem = model.accountProblem(reading.provider, reading.account);
        return (
          <div key={`${reading.provider}/${reading.account}`} class="usage-popover-provider">
            <div class="usage-popover-head">
              <ProviderMark provider={reading.provider} size={7} />
              <span class="usage-popover-name">
                {providers.name(reading.provider)}
                {model.accounts(reading.provider).length > 1
                  ? <span class="fog"> · {model.accountLabel(reading.provider, reading.account)}</span> : null}
              </span>
              {reading.plan ? <span class="usage-plan">{capitalized(reading.plan)}</span> : null}
              <span class="spacer" />
              {seenAt !== null ? <span class="usage-age">{usageAge(seenAt)}</span> : null}
              <UsageRefreshButton model={model} usages={[reading]} />
            </div>
            {problem ? (
              <div class="usage-account-problem">
                <ConnectionProblemLine problem={problem.problem} title={problem.title}
                  check={() => model.beginConnection(problem.client.provider, problem.client.account ?? undefined)} />
              </div>
            ) : failure ? (
              <div class="usage-failure error-line copy-host">
                <Icon name="triangle" size={12} />
                <span class="error-text selectable">{failure}</span>
                <CopyButton text={() => failure} tip="Copy error" reveal />
              </div>
            ) : null}
            {/* A window without a reading, such as unused credits, says nothing here. */}
            {reading.windows.filter((w) => w.used_percent != null).map((window) => {
              const isOver = over(model, reading, window);
              return (
                <div key={window.window} class="usage-popover-window" style={{ opacity: usageStale(window.observed_ms) ? 0.45 : 1 }}>
                  <span class="usage-popover-label">{usageWindowLabel(window)}</span>
                  <Gauge model={model} usage={reading} windows={[window]} height={6} />
                  <span class={`usage-popover-percent${isOver ? " over" : ""}`}>
                    {window.used_percent == null ? "–" : `${Math.round(window.used_percent)}%`}
                  </span>
                  <span class="usage-popover-reset" {...tipped(window.resets_ms != null ? `Resets ${stamp(window.resets_ms)}` : null)}>
                    {window.resets_ms != null ? `Resets in ${countdown(window.resets_ms)}` : ""}
                  </span>
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}
