// Task window frame: the sidebar beside the screen. Search and Settings, New
// task and Teams, the task list by folder with No folder last, and usage at the bottom.
import { useEffect, useRef, useState } from "preact/hooks";
import { capitalized, countdown, observedAt, spanLabel, stamp, usageAge, usageStale, usageWindowLabel } from "../app/format";
import { AppModel, providers, type AppState, type SidebarNote } from "../app/model";
import { Store, useStore, useStoreKeys } from "../app/store";
import { groupRows, shownTasks, sidebarGroups, stepFrom, TASK_KEYS } from "../app/taskOrder";
import { rowTitle } from "../app/text";
import { native } from "../native/host";
import type { ProviderUsage, TaskRow, TaskStatus } from "../native/types";
import { Button, CopyButton, Glyph, Icon, ProblemMark, PullRequestGlyph, Spinner, TurnDot, UsageRefreshButton, useNow, type GlyphKind } from "../ui/common";
import { showMenu } from "../ui/menu";
import { openChooser, type Choice, type ChoiceSection } from "../ui/Chooser";
import { followRowDrag, type Side } from "./rowDrag";
import { RoleTile } from "../ui/RoleTile";
import { usageOver } from "../ui/UsageCells";
import { TeamTile } from "../ui/Who";
import { composingKey } from "../ui/sendsOnReturn";
import { tipped } from "../ui/tips";
import { ConnectionProblemLine } from "../ui/ConnectionProblemLine";

// The sidebar's remembered choices, kept in user defaults under the native
// app's keys: when each finished task was last seen, folded groups, and how many
// finished tasks a group held when its Archive all line was closed.
// Nothing is marked seen until they are read, so a mark never overwrites them.
type Remembered = { seen: Record<string, number>; folded: readonly string[]; tidied: Record<string, number>; loaded: boolean };
const remembered = new Store<Remembered>({ seen: {}, folded: [], tidied: {}, loaded: false });
export async function loadSidebarChoices(): Promise<void> {
  const parse = <T,>(text: string | null, fallback: T): T => {
    try {
      return text ? (JSON.parse(text) as T) : fallback;
    } catch {
      return fallback;
    }
  };
  const [seen, folded, tidied] = await Promise.all(
    [native.defaultsGet("seenActivity"), native.defaultsGet("foldedGroups"), native.defaultsGet("tidiedGroups")]);
  remembered.set({ seen: parse(seen, {}), folded: parse(folded, []), tidied: parse(tidied, {}), loaded: true });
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
function closeTidy(id: string, count: number): void {
  const tidied = { ...remembered.state.tidied, [id]: count };
  remembered.set({ tidied });
  void native.defaultsSet("tidiedGroups", JSON.stringify(tidied));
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

// Product decision: tasks archived or moved to Trash from the sidebar, or a
// task started from the floating New task, leave a line above Usage for 8
// seconds with Undo or Open; a rule along its top drains over that time, so the
// line shows how long the button stays. The newest line replaces the one
// before. Reduce Motion keeps the rule still.
const NOTE_MS = 8000;
const NOTES = {
  archived: { text: (name: string) => <>Archived <span class="sidebar-note-name">{name}</span></>, action: "Undo",
    run: (model: AppModel, ids: readonly number[]) => model.archiveTasks(ids, false) },
  trashed: { text: (name: string) => <><span class="sidebar-note-name">{name}</span> moved to Trash</>, action: "Undo",
    run: (model: AppModel, [id]: readonly number[]) => { if (id !== undefined) model.restoreTask(id); } },
  started: { text: (name: string) => <>Started <span class="sidebar-note-name">{name}</span></>, action: "Open",
    run: (model: AppModel, [id]: readonly number[]) => { if (id !== undefined) model.openTask(id); } },
} as const;
function NoteLine({ model, note }: { model: AppModel; note: SidebarNote }) {
  const gone = () => { if (model.store.state.note === note) model.setNote(null); };
  // Once per note: its key gives each one its own line and time.
  useEffect(() => { const timer = setTimeout(gone, NOTE_MS); return () => clearTimeout(timer); }, []);
  const kind = NOTES[note.kind];
  return (
    <div class="sidebar-note">
      <span class="sidebar-note-time" style={{ animationDuration: `${NOTE_MS}ms` }} />
      <span class="sidebar-note-text">{kind.text(note.name)}</span>
      <Button tactile="ghost" class="sidebar-note-button" onClick={() => { kind.run(model, note.ids); gone(); }}>{kind.action}</Button>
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
  "workspaceRetry", "usageAsked", "note", "focus", "connectionAsked", "visible", "drafted",
] as const;

// Product decision: a fixed 232pt sidebar. Rows sit 8pt in from its edges and
// their text 12pt into the row; ⌘K finds a task, so there is no search field
// and no collapse.
export function Sidebar({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, SIDEBAR_KEYS);
  const { seen, folded, tidied, loaded } = useStore(remembered, (state) => state);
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
  const disabled = s.closing || s.busy;
  const group = (name: string, id: string, label: string, add: () => void, members: TaskRow[], project: string | null = null) => {
    const closed = folded.includes(id);
    const visible = rows(id, members);
    const missing = project !== null && model.folderMissing(project, s) ? {
      locate: () => void model.locateProject(project),
      remove: s.home?.projects.includes(project) ? () => model.removeProject(project) : null,
    } : null;
    const done = members.filter(finished);
    return (
      <div key={id}>
        <GroupHeader name={name} tile={project === null ? null : name} folded={closed}
          mark={closed ? urgent(members.filter((task) => !visible.includes(task))) : null}
          newLabel={label} add={add} fold={() => toggleFold(id)} missing={missing} />
        {visible.map((task) => (
          <TaskRowView
            key={task.id}
            task={task}
            selected={s.screen === "work" && s.selected === task.id}
            shown={s.screen === "work" && s.selected !== task.id && shown.has(task.id)}
            shortcut={held ? keyName(keys.indexOf(task)) : undefined}
            unread={unread(task)}
            // A draft in a pane shows there, so only a task out of view gets the pencil.
            drafted={!shown.has(task.id) && s.drafted.includes(task.id)}
            disabled={disabled}
            open={(split) => openTask(model, task, split)}
            drop={(side) => dropTask(model, task, side)}
            rename={(title) => model.renameTask(task.id, title)}
            archive={() => archiveWithUndo(model, [task])}
            trash={() => trashWithUndo(model, task)}
          />
        ))}
        {!closed && tidyShows(done.length, tidied[id]) ? (
          <TidyLine count={done.length} disabled={disabled}
            archive={() => archiveWithUndo(model, done)} close={() => closeTidy(id, done.length)} />
        ) : null}
      </div>
    );
  };
  const usage = model.activeUsage(s);
  return (
    <nav class="sidebar" onKeyDown={stepRows}>
      <div class="sidebar-lights">
        <Button tactile="ghost" class="sidebar-tool" tip="Go to task, ⌘K" aria-label="Go to task" onClick={() => goToTask(model)}>
          <Icon name="magnifier" size={14} />
        </Button>
        <Button
          tactile="ghost"
          class={`sidebar-tool${s.screen === "settings" ? " on" : ""}`}
          tip="Settings, ⌘,"
          aria-label="Settings"
          onClick={() => model.setScreen("settings")}
        >
          <Icon name="gear" size={14} />
        </Button>
      </div>
      <NavRow glyph="plus" title="New task" shortcut="⌘N" selected={newTaskOpen}
        disabled={!s.opened || s.closing} action={() => model.startNewTask()} />
      <NavRow glyph="people" title="Teams" selected={s.screen === "teams"} action={() => model.setScreen("teams")} />
      {needed > 0 ? (
        <Button class="nav-row needs-you" disabled={disabled} onClick={() => nextTaskNeedingYou(model)}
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
      {s.note ? <NoteLine key={`${s.note.kind}-${s.note.ids.join()}`} model={model} note={s.note} /> : null}
      {usage.length > 0 ? <UsageMeters model={model} usage={usage} visible={s.visible} /> : null}
    </nav>
  );
}

// Product decision: a group with five or more finished tasks shows one line
// under its rows that archives them all. Finished means done with no pull
// request still open, since an open one still waits for its merge. Closing the
// line keeps it away until the group holds twice as many finished tasks as then.
const TIDY_FROM = 5;
function finished(task: TaskRow): boolean {
  return task.status?.kind === "done" && lastPullRequest(task)?.state !== "open";
}
function tidyShows(count: number, closedAt: number | undefined): boolean {
  return count >= TIDY_FROM && (closedAt === undefined || count >= closedAt * 2);
}
function TidyLine({ count, disabled, archive, close }: { count: number; disabled: boolean; archive: () => void; close: () => void }) {
  return (
    <div class="tidy-line">
      <Icon name="archive" size={12} />
      <span class="tidy-count">{count} finished</span>
      <Button tactile="ghost" class="tidy-archive" disabled={disabled} onClick={archive}>Archive all</Button>
      <Button tactile="ghost" class="tidy-close" tip="Hide" aria-label="Hide" onClick={close}>
        <Icon name="xmark" size={9} />
      </Button>
    </div>
  );
}

function archiveWithUndo(model: AppModel, tasks: readonly TaskRow[]): void {
  model.archiveTasks(tasks.map((task) => task.id));
  const name = tasks.length === 1 ? rowTitle(tasks[0]!) : `${tasks.length} tasks`;
  model.setNote({ kind: "archived", ids: tasks.map((task) => task.id), name });
}

// Move to Trash asks nothing: a running task stops, and Undo or Settings ›
// Archive restores it for 30 days.
function trashWithUndo(model: AppModel, task: TaskRow): void {
  model.trashTask(task.id);
  model.setNote({ kind: "trashed", ids: [task.id], name: rowTitle(task) });
}

// ↑ and ↓ move between the rows, folder headers included, and Home and End go
// to the first and last, as in a macOS sidebar; Tab still reaches each button.
const ROW_KEYS = new Set(["ArrowDown", "ArrowUp", "Home", "End"]);
function stepRows(event: KeyboardEvent): void {
  if (!ROW_KEYS.has(event.key) || event.altKey || event.metaKey || event.ctrlKey) return;
  const sidebar = event.currentTarget as HTMLElement;
  const rows = [...sidebar.querySelectorAll<HTMLElement>(".nav-row:not(:disabled), .group-fold, .task-row:not(:disabled)")];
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
// error, else the dot or pause of one that waits for the user, else the arc if
// one runs, so folding never hides a question or a failure behind a newer task.
function urgent(members: readonly TaskRow[]): TaskStatus | null {
  return (members.find((task) => failed(task.status)) ?? members.find((task) => waits(task.status))
    ?? members.find((task) => runs(task.status)))?.status ?? null;
}

// A folder or No folder: a press folds its rows, and its add button starts
// another task in it. Folded, it carries its rows' most urgent mark where a
// row's mark sits.
//
// Product decision: a folder shows a 12pt tile with its name's first letter and
// No folder a folder glyph; the fold chevron shows only while the header is
// hovered or focused. A folder that is gone says "missing" in place of the add
// button, since no task can start there, and its folded mark stays beside it.
// That word and a right-click on the header open Locate Folder… and, while New
// task lists the folder, Remove from Folder List. Its tasks stay under it.
function GroupHeader({ name, tile, folded, mark, newLabel, add, fold, missing }: {
  name: string; tile: string | null; folded: boolean; mark: TaskStatus | null; newLabel: string; add: () => void; fold: () => void;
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
      <button type="button" class="group-fold" onClick={fold} aria-expanded={!folded}
        aria-label={`${name}${mark ? `, ${statusLabel(mark)}` : ""}`}>
        {tile === null ? <span class="group-tile plain"><Glyph kind="folder" size={12} /></span>
          : <span class="group-tile">{initial(tile)}</span>}
        <span class="group-name">{name}</span>
        <span class={`group-chevron${folded ? " folded" : ""}`}><Icon name="chevronDown" size={8} /></span>
      </button>
      {missing ? (
        <>
          {mark ? <span class="status-icon"><StatusIcon status={mark} /></span> : null}
          <Button tactile="ghost" class="group-missing" tip="Folder not found" aria-label={`${name} folder not found`}
            aria-haspopup="menu" onClick={menu}>
            <Glyph kind="folder" size={11} />missing
          </Button>
        </>
      ) : (
        <span class="group-end">
          {mark ? <span class="status-icon"><StatusIcon status={mark} /></span> : null}
          <Button tactile="ghost" class="group-add" tip={newLabel} aria-label={newLabel} onClick={add}>
            <Icon name="plus" size={11} />
          </Button>
        </span>
      )}
    </div>
  );
}

// One line: the task's name and one mark at its end. A done task the user has
// seen reads in fog; the selected one and an unread finish read in ink, the
// unread one bold. Hover or focus swaps the mark for Archive and Move to Trash;
// a right-click, or the menu key on a focused row, opens the row's menu.
function TaskRowView({ task, selected, shown, shortcut, unread, drafted, disabled, open, drop, rename, archive, trash }: {
  task: TaskRow; selected: boolean; shown: boolean; shortcut?: string; unread: boolean; drafted: boolean; disabled: boolean;
  open: (split: boolean) => void; drop: (side: Side) => void; rename: (title: string) => void; archive: () => void; trash: () => void;
}) {
  const name = rowTitle(task);
  const [renaming, setRenaming] = useState(false);
  const menu = (event: MouseEvent | KeyboardEvent) => {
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
          <RenameField current={name} done={(title) => { setRenaming(false); if (title !== null) rename(title); }} />
        </div>
      </div>
    );
  }
  const mark = rowMark(task, drafted);
  return (
    <div class="task-row-wrap" ref={wrap} onContextMenu={menu}>
      <Button
        class={`task-row${selected ? " selected" : ""}${shown ? " shown" : ""}${unread ? " unread" : ""}${task.title === null ? " provisional" : ""}`}
        disabled={disabled}
        onClick={(event: MouseEvent) => open(event.altKey)}
        onKeyDown={(event: KeyboardEvent) => {
          if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) menu(event);
        }}
        // Dragged onto the left or right half of the task panes, the row opens there.
        onPointerDown={(event: PointerEvent) => { if (!disabled) followRowDrag(event, event.currentTarget as HTMLElement, name, drop); }}
        // Hover swaps the mark for the row's buttons, so the tip names what the mark said.
        tip={mark?.tip}
        aria-label={`${name}${mark ? `, ${mark.tip}` : ""}${unread ? ", unread" : ""}`}
        aria-current={selected ? "page" : undefined}
      >
        {/* A request line stands in, faded, until Lead names the task. */}
        <span class="task-name">{name}</span>
        {shortcut ? <span class="nav-key">{shortcut}</span> : <span class="status-icon">{mark?.icon}</span>}
      </Button>
      <span class="task-actions">
        <Button tactile="ghost" class="task-action" tip="Archive" aria-label={`Archive ${name}`} disabled={disabled} onClick={archive}>
          <Icon name="archive" size={12} />
        </Button>
        <Button tactile="ghost" class="task-action" tip="Move to Trash" aria-label={`Move ${name} to Trash`} disabled={disabled} onClick={trash}>
          <Icon name="trash" size={12} />
        </Button>
      </span>
    </div>
  );
}

// A row's one mark, most urgent first: the task's status (arc, triangle, dot
// or pause), then a message the user left unsent, then its last pull request.
// The tip names it, since the mark alone carries no words.
// Product decision: the canvas draws an open pull request in ink and a closed
// one in red, unlike the result card's green and gray.
const PR_MARKS: Record<string, { color: string; tip: string }> = {
  open: { color: "var(--ink)", tip: "PR open" },
  merged: { color: "var(--merged)", tip: "PR merged" },
  closed: { color: "var(--red)", tip: "PR closed" },
};
function rowMark(task: TaskRow, drafted: boolean): { icon: preact.JSX.Element; tip: string } | null {
  const status = task.status;
  if (runs(status) || failed(status) || waits(status)) {
    return { icon: <StatusIcon status={status} />, tip: statusLabel(status) };
  }
  if (drafted) return { icon: <span class="mark-in" key="draft"><Icon name="pencil" size={11} color="var(--fog)" /></span>, tip: "Unsent draft" };
  const state = lastPullRequest(task)?.state ?? null;
  const pr = state ? PR_MARKS[state] : undefined;
  return pr ? { icon: <span class="mark-in" key={state}><PullRequestGlyph state={state} size={12} color={pr.color} /></span>, tip: pr.tip } : null;
}
function lastPullRequest(task: TaskRow): TaskRow["pull_requests"][number] | undefined {
  return task.pull_requests[task.pull_requests.length - 1];
}

// Five states: an arc while work moves or waits for a usage reset on its own;
// the red triangle every error shows when the task stopped on one; an amber dot
// when it is the user's turn (a question, an approval, a limit); a pause when
// the user stopped it; and nothing otherwise. A state change swaps the mark
// with a short ease; the first render does not.
export function StatusIcon({ status }: { status: TaskStatus | null }) {
  if (runs(status)) return <span class="mark-in" key="arc"><Spinner size={10.5} color="var(--quiet)" /></span>;
  if (failed(status)) return <span class="mark-in" key="error"><ProblemMark size={10} /></span>;
  if (status?.kind === "stopped") return <span class="mark-in" key="pause"><Icon name="pause" size={10} color="var(--fog)" /></span>;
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

// The states that need the user: the dot, the pause, or the triangle for an
// error, which StatusIcon tells apart. ⌥⌘], ⌘K, Needs you and folded groups
// count them all, as the Dock badge does.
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

type Window = ProviderUsage["windows"][number];

// Product decision: one line per connected platform: a 14pt tile with the
// platform's first letter in one ink, its name in capitals, and a domino of 14
// dots per shared window, 4pt wide and 3pt apart. The shorter window (5h) is a
// 3pt row in a lighter ink above the longer one (7d) at 4pt, and a partly
// reached dot is lighter still. Past 70% of any window every dot of the line
// turns amber; at a saved cap or used up, red. A window that is neither 5h nor
// 7d (day, month) puts its name at the end. With several accounts the line
// shows the first connected one. Hover tells every window's figure and reset
// and each model's own window, such as Fable's; a press opens the popover
// with every account, refresh, errors and Check.
const DOTS = 14;
const WARN_FROM = 70;
const STANDARD_SPANS = new Set([300, 10080]);

function UsageMeters({ model, usage, visible }: { model: AppModel; usage: ProviderUsage[]; visible: boolean }) {
  const [open, setOpen] = useState(false);
  // One clock for the lines' tips and fades, stopped while the window is hidden.
  useNow(30_000, visible);
  return (
    <div class="usage">
      {platformLines(model, usage).map((reading) => (
        <UsageLine key={reading.provider} model={model} reading={reading} open={open} toggle={() => setOpen(!open)} />
      ))}
      {open ? <UsagePopover model={model} usage={usage} close={() => setOpen(false)} /> : null}
    </div>
  );
}

// The first connected account's reading for each platform, in Home's order.
function platformLines(model: AppModel, usage: readonly ProviderUsage[]): ProviderUsage[] {
  const lines = new Map<string, ProviderUsage>();
  for (const reading of usage) {
    if (lines.has(reading.provider)) continue;
    const first = model.accounts(reading.provider)[0]?.account;
    lines.set(reading.provider, usage.find((u) => u.provider === reading.provider && u.account === first) ?? reading);
  }
  return [...lines.values()];
}

function UsageLine({ model, reading, open, toggle }: { model: AppModel; reading: ProviderUsage; open: boolean; toggle: () => void }) {
  const name = providers.name(reading.provider);
  const shared = model.sharedWindows(reading).slice(0, 2);
  const tone = usageTone(model, reading, shared);
  const odd = shared.filter((w) => !STANDARD_SPANS.has(w.duration_minutes ?? 0)).map(spanName).join(" · ");
  // The account needs the user (signed out, an update): the amber dot of a task
  // waiting on them. Else a failed read: the popover says why.
  const problem = model.accountProblem(reading.provider, reading.account);
  const failure = model.usageReadHelp(reading);
  return (
    // An old read fades instead of passing for the current value.
    <Button class="usage-line" tip={usageTip(model, reading, problem?.title ?? failure)} aria-expanded={open} onClick={toggle}
      aria-label={`${name} usage`} style={{ opacity: usageStale(observedAt(reading)) ? 0.45 : 1 }}>
      <span class="usage-tile">{initial(name)}</span>
      <span class="usage-name">{name}</span>
      {shared.length > 0 ? <Domino windows={shared} tone={tone} /> : <span class="spacer" />}
      {odd ? <span class="usage-span">{odd}</span> : null}
      {problem ? <TurnDot /> : failure ? <ProblemMark /> : null}
    </Button>
  );
}

// Red once a window reaches its cap, amber past 70%, else the ink.
function usageTone(model: AppModel, reading: ProviderUsage, windows: readonly Window[]): "over" | "warn" | "" {
  if (windows.some((w) => over(model, reading, w))) return "over";
  return windows.some((w) => (w.used_percent ?? 0) > WARN_FROM) ? "warn" : "";
}

// A folder's or platform's first letter, in place of its logo.
function initial(name: string): string {
  return [...name][0]?.toUpperCase() ?? "";
}

// "day" and "month" by name; other spans as "5h" or "2d".
function spanName(window: Window): string {
  const minutes = window.duration_minutes ?? 0;
  if (minutes === 1440) return "day";
  if (minutes >= 28 * 1440 && minutes <= 31 * 1440) return "month";
  return spanLabel(minutes, window.window);
}

// One line per window with a reading: its figure and time to reset, model
// windows included, then what keeps the account from reading.
function usageTip(model: AppModel, reading: ProviderUsage, problem: string): string {
  const lines = reading.windows.filter((w) => w.used_percent != null).map((w) =>
    `${usageWindowLabel(w)} ${Math.round(w.used_percent ?? 0)}%${w.resets_ms != null ? `, resets in ${countdown(w.resets_ms)}` : ""}`);
  return [...lines, ...(problem ? [problem] : [])].join("\n") || providers.name(reading.provider);
}

function over(model: AppModel, usage: ProviderUsage, window: Window): boolean {
  return usageOver(window.used_percent ?? null, model.cap(usage.provider, usage.account, window.window));
}

// Rows of dots, shortest window first. The tone colors every lit dot.
function Domino({ windows, tone }: { windows: readonly Window[]; tone: string }) {
  return (
    <span class={`domino${tone ? ` ${tone}` : ""}`} aria-hidden="true">
      {windows.map((window, index) => {
        const lit = DOTS * Math.min(1, Math.max(0, (window.used_percent ?? 0) / 100));
        return (
          <span key={window.window} class={`domino-row${index < windows.length - 1 ? " short" : ""}`}>
            {Array.from({ length: DOTS }, (_, i) => {
              const amount = Math.min(1, Math.max(0, lit - i));
              return <i key={i} class={amount >= 1 ? "lit" : amount > 0 ? "part" : undefined} />;
            })}
          </span>
        );
      })}
    </span>
  );
}

// Every observed window per account, with the saved ceiling and time to reset.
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
        const name = providers.name(reading.provider);
        return (
          <div key={`${reading.provider}/${reading.account}`} class="usage-popover-provider">
            <div class="usage-popover-head">
              <span class="usage-tile">{initial(name)}</span>
              <span class="usage-popover-name">
                {name}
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
              const tone = usageTone(model, reading, [window]);
              return (
                <div key={window.window} class="usage-popover-window" style={{ opacity: usageStale(window.observed_ms) ? 0.45 : 1 }}>
                  <span class="usage-popover-label">{usageWindowLabel(window)}</span>
                  <Domino windows={[window]} tone={tone} />
                  <span class={`usage-popover-percent${tone === "over" ? " over" : ""}`}>
                    {`${Math.round(window.used_percent ?? 0)}%`}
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
