// The page's app state and its link to the core: what the screens show and
// when they read the core. The shell keeps only the window and macOS services.
// AppModel holds what spans the window: Home, New task, Settings, Teams, the
// panes and the focus. TaskDrafts keeps unsent input across pane changes. A
// `core-changed` notice marks what to read again; a pane reads only when its
// own task changed, and one timer here and one in each pane batch the reads.
import { CrewDrafts } from "./crewDrafts";
import { call, type MenuBarUsage, native, NativeFailure, type ShellEvents } from "../native/host";
import { requests, type LimitChoice, type NativeRequest, type RoleBinding, type RoleModelChoice, type TeamApproval } from "../native/requests";
import type { JSONValue } from "../native/schema";
import { Who } from "../native/types";
import type {
  TaskRecap,
  AccountUse, ArchiveReply, ClientConfiguration, ConnectionFailure, CoreChange, CreatedTaskReply,
  MissingModelChoice, CLIConnectionProgress, CrewsReply, Effort, ElicitationDecision, ExecutionReference, ExecutionSnapshot, FolderHead, HomeReply, ModelCapability, ModelIdentity, ProjectInfoReply,
  ProviderUsage, RecordBook, RepoFiles, RoleDefinition, RoleIdentity, RoleOverride, RoleReference, RoleRevision, RoleSymbol, ShutdownStatus,
  SignInProgress, StartupFailure, StorageStatus, TaskCreation, TaskRow, TaskViewReply,
  TrashCursor, TrashReply, WorkspaceRestoreStatus, WorkspaceRetryInfoData,
  NotificationPreferences, WorkspaceFilesReply,
} from "../native/types";
import { menuBarTasks, TaskAlerts } from "./alerts";
import { measured, type MeasuredWindow, providers, staleMeter, usageKey, UsageReads } from "./usage";
import { basename, messageLimitError, usageOver, usageStaleAt } from "./format";
import { connectionProblemTitle, creationNews, newerCliReason, rowTitle } from "./text";
import { CreationPoll, canStopCreation, creationActive } from "./creation";
import { matches, readTaskState, validItems, writeTaskState } from "./taskStorage";
import { attachment, TaskDrafts } from "./drafts";
import { RefreshRead, RefreshTimer } from "./refresh";
import { sameJSON, Store } from "./store";
import type { SettingsSection } from "./settingsSections";
import { TaskView } from "./taskView";
import { terminalChanged } from "./terminal";

export type Screen = "work" | "newTask" | "settings" | "teams";
// A model only a newer CLI copy offers (E61): listed greyed with why, and
// `update` when picking it should ask Bremen to install that copy now.
export interface WaitingModel {
  readonly model: ModelIdentity;
  readonly reason: string;
  readonly update?: () => void;
}

export interface QueuedMessage {
  readonly expectedText: string;
  readonly files: readonly { name: string; path: string }[];
  readonly id: number;
  readonly text: string;
  // The role call it goes to directly; null is the Lead.
  readonly to: number | null;
  // The core decides; a message about to be delivered can refuse changes.
  readonly editable: boolean;
  // Waiting for the Lead to wake; it can be sent now instead.
  readonly held: boolean;
}
export function canEditQueued(original: Pick<QueuedMessage, "id" | "expectedText">, current: QueuedMessage | undefined): boolean {
  return !!current?.editable && current.id === original.id && current.expectedText === original.expectedText;
}
export interface TaskAttachment {
  readonly id: string;
  readonly name: string;
  readonly path: string;
}

export const AUTO: Who = { kind: "auto" };

// A choice of the window's own, such as a hidden sidebar, kept in the page's
// storage rather than the core: it is not the user's data.
const SIDEBAR_HIDDEN = "sidebarHidden";
// Set once a task's team was first saved; Save team then drops its hint (E57).
const TEAM_SAVED = "teamSaved";
// Most reads append to the list. Only a refresh can overlap older rows.
function olderIndex(rows: TrashReply["tasks"], cursor: TrashCursor): number {
  const last = rows.at(-1);
  if (!last || compareTrash(trashKey(last), cursor) >= 0) return rows.length;
  return rows.findIndex(row => compareTrash(trashKey(row), cursor) < 0);
}

function trashKey(row: TrashReply["tasks"][number]): TrashCursor {
  return { deleted_ms: row.deleted_ms, task_id: row.task.id };
}

function compareTrash(a: TrashCursor, b: TrashCursor): number {
  return a.deleted_ms - b.deleted_ms || a.task_id - b.task_id;
}

function remembered(key: string): boolean {
  try { return globalThis.localStorage?.getItem(key) === "1"; } catch { return false; }
}
function remember(key: string, on: boolean): void {
  try { globalThis.localStorage?.setItem(key, on ? "1" : "0"); } catch { /* A page without storage forgets it. */ }
}

export interface TaskCrew {
  // The task's pinned team revision.
  readonly reference: ExecutionReference;
  // The saved team's name; none for Auto.
  readonly name: string | null;
  // This task runs a role on a model or effort other than its team's.
  readonly changed: boolean;
  // The saved team this task's team was saved as, until it changes again.
  readonly savedAs: { readonly teamId: number; readonly name: string } | null;
  readonly members: readonly {
    id: string; symbol: RoleSymbol; name: string; model: ModelIdentity | null; effort: Effort | null; lead: boolean;
    // Where the model and effort come from: changed in this task, the team's
    // own values, or the role's (E09), as the core reports it; null when it
    // did not.
    scope: "role" | "team" | "this task" | null;
  }[];
}

// Older Home pages the user asked for, kept across refreshes of the first page.
export interface OlderTasks {
  readonly rows: readonly TaskRow[];
  readonly cursor: number | null;
  readonly pages: number;
  readonly pending: symbol | null;
}

// A search result can arrive before the page it belongs to.
function mergeRows(previous: readonly TaskRow[], incoming: readonly TaskRow[]): TaskRow[] {
  const rows = new Map(previous.map((row) => [row.id, row]));
  for (const row of incoming) rows.set(row.id, row);
  return [...rows.values()].sort((a, b) => b.id - a.id);
}

function currentRows(rows: readonly TaskRow[], home: HomeReply | null): readonly TaskRow[] {
  if (!home || !rows.length) return rows;
  const tasks = new Map(home.notification_tasks.map(task => [task.id, task]));
  const current: TaskRow[] = [];
  for (const row of rows) {
    const task = tasks.get(row.id);
    if (!task) continue;
    const title = task.title ?? null;
    const status = task.status ?? null;
    current.push(title === row.title && sameJSON(status, row.status) ? row : { ...row, title, status });
  }
  return current;
}

export interface Detail {
  readonly title: string;
  readonly text: string;
}

export interface SidebarNote {
  readonly kind: "archived" | "trashed" | "started";
  // Several when a group's finished tasks were archived together.
  readonly ids: readonly number[];
  // Kept with the note: an archived or trashed task's row leaves Home.
  readonly name: string;
}

export interface AppState {
  readonly home: HomeReply | null;
  readonly older: OlderTasks;
  readonly storage: StorageStatus | null;
  readonly opened: boolean;
  readonly dataDirectory: string | null;
  readonly copyingDiagnostics: boolean;
  // Set while quitting; no new work is admitted.
  readonly closing: boolean;
  // A state-changing request is running; one runs at a time.
  readonly busy: boolean;
  // A failed open: its words, and what the core knows of the cause (damaged or newer data).
  readonly startupFailure: { readonly text: string; readonly detail: StartupFailure | null } | null;
  readonly error: string | null;
  // The error is about folder access, which System Settings grants.
  readonly errorOpensSettings: boolean;
  readonly projectError: boolean;
  readonly screen: Screen;
  // The sidebar is hidden (⌘\); the window remembers it across launches.
  readonly sidebarHidden: boolean;
  // The first run (E84–E87): a launch with no saved account opens
  // Subscriptions; once one works, Choose a folder asks where the team works,
  // then New task opens there. Leaving the folder step ends it.
  readonly firstRun: "subscriptions" | "folder" | null;
  // The section Settings shows; it stays when Settings closes.
  readonly settingsSection: SettingsSection;
  // The team Teams opens on, from a task's "Saved as"; Teams takes it once.
  readonly teamsOpen: number | null;
  // The tasks shown side by side, one or two, and the pane the sidebar,
  // shortcuts and links act on.
  readonly panes: readonly TaskView[];
  readonly focus: number;
  // Absent while loading, null if the saved task needs no new checkout.
  readonly workspaceRetries: ReadonlyMap<number, NonNullable<WorkspaceRetryInfoData["retry"]> | null | { error: string }>;
  readonly crews: CrewsReply | null;
  readonly crewLoadFailed: boolean;
  // Teams' record of what roles and teams have done; read when Teams opens.
  readonly records: RecordBook | null;
  // New task draft: the request, who works, the folder and the starting branch.
  readonly newRequest: string;
  // An explicit choice belongs to the draft even before the first keystroke.
  readonly choicesMade: boolean;
  readonly newChoice: Who;
  readonly project: string;
  // Empty means the repository's default branch, resolved when the task is created.
  readonly base: string;
  readonly projectInfo: ProjectInfoReply | null;
  // A discarded copy (null) still delays shutdown, but no composer waits for it.
  readonly importing: readonly (number | "new" | null)[];
  readonly newAttachments: readonly TaskAttachment[];
  // The new-task composer floats over the task on screen, which stays there.
  readonly floatNew: boolean;
  // Bumped when New task is asked for while one is open; its box takes the cursor.
  readonly newTaskAsked: number;
  // The sidebar's line above Usage: tasks just archived or moved to Trash from
  // the sidebar, or a task just started from the floating composer. The newest
  // replaces the one before.
  readonly note: SidebarNote | null;
  // Tasks whose message box holds text that was not sent, for the sidebar's
  // pencil. Changes only when a task gains or loses one, not on each key.
  readonly drafted: readonly number[];
  readonly seen: Readonly<Record<string, number>>;
  // The one background creation the host allows; kept across navigation.
  readonly creation: TaskCreation | null;
  // One-line notes about how a task started, such as a failed fetch.
  readonly startNotices: Readonly<Record<number, string>>;
  // During search, browseCount marks the prefix to keep on exit.
  // next_before always follows that prefix, even after a restore.
  readonly trash: (TrashReply & { browseCount?: number }) | null;
  // Close applies only to the last observed failure, even across pane changes.
  readonly dismissedPush: Readonly<Record<number, number>>;
  readonly archiveFailed: boolean;
  // A failed read keeps its page and the rows collected before it for retry.
  readonly trashRead: { search: boolean; retry?: () => void } | null;
  readonly archive: ArchiveReply | null;
  // A saved record, in a modal card over the window.
  readonly detail: Detail | null;
  // Next role minute, usage reset or fade. Display changes never request readings.
  readonly statusChangeAt: number | null;
  // Accounts whose usage the core is reading, or that were just asked for.
  readonly usageAsked: readonly string[];
  // The provider whose connection check was just asked for, until the host answers.
  readonly connectionAsked: string | null;
  readonly visible: boolean;
  readonly active: boolean;
}

// Change scopes the core reports.
// `all` is every scope a view refreshes; open terminals read on `terminal`.
export const Scope = { task: 1, home: 2, storage: 4, terminal: 8, all: 7 } as const;

// The most tasks one task_recaps request reads; the host refuses more.
const RECAPS_AT_ONCE = 20;
// Product decision: a folder's file list is read again after ten seconds.
const MENTION_FILES_FRESH = 10_000;
// Product decision: past 70% of a window the usage dots turn amber.
const USAGE_WARN_FROM = 70;

type SubmittedDraft = Pick<AppState, "newRequest" | "newAttachments" | "floatNew" | "project" | "base" | "newChoice"> & {
  selection: number;
  done: () => void;
};

type CreationResult = { draft?: SubmittedDraft; origin?: Pick<SubmittedDraft, "selection" | "floatNew"> };

type NewDraft = Pick<AppState, "choicesMade" | "newRequest" | "newAttachments" | "newChoice" | "project" | "base"> & {
  attachmentDraftID: ReturnType<typeof crypto.randomUUID>;
};

export function unreadFinish(task: Pick<TaskRow, "id" | "status" | "last_activity_ms">, seen: AppState["seen"]): boolean {
  return task.status?.kind === "done" && (task.last_activity_ms ?? 0) > (seen[task.id] ?? 0);
}

export class AppModel {
  // `announce` reads text to VoiceOver, interrupting it when urgent; the page
  // passes it, as the model draws nothing.
  constructor(private readonly announce: (text: string, urgent?: boolean) => void = () => {}) {}
  readonly store = new Store<AppState>({
    home: null, older: { rows: [], cursor: null, pages: 0, pending: null },
    storage: null, opened: false, dataDirectory: null, copyingDiagnostics: false, closing: false, busy: false, startupFailure: null, error: null,
    errorOpensSettings: false, projectError: false, screen: "work", firstRun: null, sidebarHidden: remembered(SIDEBAR_HIDDEN), settingsSection: "general", teamsOpen: null, floatNew: false, newTaskAsked: 0, note: null, drafted: [], seen: {}, panes: [], focus: 0,
    workspaceRetries: new Map(), crews: null, crewLoadFailed: false, records: null, newRequest: "", choicesMade: false, newChoice: AUTO, project: "", base: "",
    projectInfo: null, importing: [], newAttachments: [], creation: null, startNotices: {}, trash: null, dismissedPush: {}, archiveFailed: false, trashRead: null, archive: null, detail: null,
    statusChangeAt: null, usageAsked: [], connectionAsked: null, visible: true, active: true,
  });
  private get s(): AppState {
    return this.store.state;
  }
  private set(patch: Partial<AppState>): void {
    const before = this.s;
    // A delayed response may navigate only until the next change of destination.
    if ((["screen", "panes", "focus", "floatNew", "newTaskAsked"] as const)
      .some(key => key in patch && patch[key] !== before[key])) this.selection++;
    // A later error owns the banner even when its message is identical.
    this.store.set("error" in patch ? { projectError: false, ...patch } : patch);
    if (before.opened && (before.choicesMade !== this.s.choicesMade || before.newRequest !== this.s.newRequest || before.newAttachments !== this.s.newAttachments
      || before.project !== this.s.project || before.base !== this.s.base || before.newChoice !== this.s.newChoice)) {
      const { choicesMade, newRequest, newAttachments, newChoice, project, base } = this.s;
      if (this.hasNewDraft()) {
        writeTaskState("new", { choicesMade, newRequest, newAttachments, newChoice, project, base, attachmentDraftID: this.attachmentDraftID } satisfies NewDraft);
      } else if (this.hasNewDraft(before)) writeTaskState("new", null);
    }
    // Going anywhere else ends the first run's step: Subscriptions for
    // another place to work, the folder step for anything but New task.
    const firstRun = this.s.firstRun;
    if ((firstRun === "subscriptions" && this.newTaskOpen(this.s)) || (firstRun === "folder" && !this.newTaskOpen(this.s))) {
      this.store.set({ firstRun: null });
    }
    // The tasks shown to an active app clear their delivered notifications as
    // soon as they show, not at the next Home read.
    const seen = (["visible", "screen", "panes", "active"] as const).some((key) => before[key] !== this.s[key]);
    if (seen && this.s.home) this.notificationsSeen(this.s.home);
    if (this.s.opened && (seen || before.home !== this.s.home || before.older !== this.s.older)) {
      this.markShownFinishes();
    }
  }
  private notificationsSeen(home: HomeReply): void {
    const prefs = home.notifications;
    // Ask for permission once there is work to hear about, not on an empty first run.
    const ask = home.notification_tasks.length > 0
      && [prefs.response_needed, prefs.completed, prefs.failed].some((delivery) => delivery !== "off");
    const shown = this.s.active ? this.showing() : [];
    this.alerts.viewed(shown);
    void native.notificationsSeen(shown, ask);
  }
  // The tasks the window shows.
  showing(state = this.s): number[] {
    return state.visible && state.screen === "work" ? state.panes.map((pane) => pane.id) : [];
  }
  // The pane the sidebar, shortcuts and links act on.
  focused(state = this.s): TaskView | null {
    return state.panes[state.focus] ?? null;
  }

  // Settings and Teams keep the panes open without selecting a sidebar task.
  currentTaskId(state = this.s): number | null {
    return state.screen === "work" ? this.focused(state)?.id ?? null : null;
  }

  // Reads take their place when sent. Commands publish their result when
  // they finish, superseding any earlier background reads.
  private snapshotOrder = 0;
  private homeOrder = 0;
  private storageOrder = 0;
  beginRead(): number {
    return ++this.snapshotOrder;
  }
  private homeRefresh = new RefreshRead();
  // After an archive, the next Home cursor is the start of the older pages.
  private reloadPages = false;
  private storageRefresh = new RefreshRead();
  private refreshTimer = new RefreshTimer();
  private reattachRequested = false;
  readonly drafts = new TaskDrafts(id => {
    this.pane(id)?.syncDraft();
    this.markDrafted(id);
  });
  // Tasks whose terminal the user showed in this run. A pane that moves to
  // another task keeps its terminal hidden there, so no shell starts unasked.
  private shownTerminals = new Set<number>();
  private projectRead: { path: string } | null = null;
  // Who the user picked in each folder this session, before any task starts there.
  private readonly pickedWho = new Map<string, Who>();
  // A workspace retry may have no submitted draft.
  private creationDone: CreationResult | null = null;
  private creationPoll = new CreationPoll(
    () => this.s.opened && !this.s.closing ? this.s.creation : null,
    (value) => this.applyCreation(value),
    (error) => this.failed(error),
  );
  private pendingNotificationTask: number | null = null;
  readonly usage = new UsageReads();
  private alerts = new TaskAlerts((provider) => providers.name(provider));
  attachmentDraftID = crypto.randomUUID();
  // ---- Derived values ------------------------------------------------------

  // Sidebar pages and activity times may arrive in either order.
  syncOlderActivity(times: Readonly<Record<string, number | null>>): void {
    const { older } = this.s;
    const rows = older.rows.map(row => {
      const time = times[row.id];
      return time == null || time <= (row.last_activity_ms ?? 0) ? row : { ...row, last_activity_ms: time };
    });
    if (rows.some((row, i) => row !== older.rows[i])) this.set({ older: { ...older, rows } });
  }

  // Titles are already in Home. Only the older folders require a read.
  olderSearchRows(rows: readonly TaskRow[], state = this.s) {
    const loaded = new Set(rows.map(row => row.id));
    return (state.home?.notification_tasks ?? []).filter(row => !loaded.has(row.id) && row.id !== this.reservedTask(state));
  }
  olderFolders(before: number) {
    return call(requests.taskFolders(before));
  }
  // A shortcut, notification or search can name a task beyond the sidebar.
  // The last selection wins if two reads cross. Keep the scroll cursor intact.
  private selection = 0;
  private reservedTask(state: AppState) {
    return state.creation && creationActive(state.creation) ? state.creation.progress?.task_id : null;
  }
  canOpenListedTask(id: number): boolean {
    const { home } = this.s;
    return id !== this.reservedTask(this.s) && (!!this.taskRow(id) || !!home?.notification_tasks.some(row => row.id === id));
  }
  async openListedTask(id: number, split = false, stillWanted = () => true): Promise<boolean> {
    if (this.s.closing || this.s.busy) return false;
    const selection = ++this.selection;
    if (!this.canOpenListedTask(id)) return false;
    let row = this.taskRow(id);
    if (!row && this.s.home?.next_before != null) {
      const { home } = this.s;
      const current = () => selection === this.selection && !this.s.closing && stillWanted();
      try {
        row = (await call(requests.listedTask(id))) ?? undefined;
      } catch (error) {
        if (current()) this.failed(error);
        return false;
      }
      if (!current() || row?.id !== id || !this.canOpenListedTask(id)) return false;
      const { older } = this.s;
      const incoming = home === this.s.home ? [row] : currentRows([row], this.s.home);
      this.set({ older: { ...older, rows: mergeRows(older.rows, incoming) } });
    }
    if (this.s.closing || this.s.busy) return false;
    const prepare = row?.prepared === false;
    if (split) this.openInSplit(id, prepare);
    else this.openTask(id, prepare);
    return true;
  }
  // Tasks, newest page first, then any older pages the user loaded. A task
  // still being created cannot be opened or trashed yet.
  taskRows(state = this.s): TaskRow[] {
    const reserved = this.reservedTask(state);
    const first = state.home?.tasks ?? [];
    const shown = new Set(first.map((row) => row.id));
    return [...first, ...state.older.rows.filter((row) => !shown.has(row.id))].filter((row) => row.id !== reserved);
  }
  // One listed task, found without building the whole list.
  taskRow(id: number | null, state = this.s): TaskRow | undefined {
    if (id === null) return undefined;
    return state.home?.tasks.find((row) => row.id === id) ?? state.older.rows.find((row) => row.id === id);
  }
  // The role when one role works alone on the task; null when a team works.
  aloneRole(id: number | null, state = this.s): RoleIdentity | null {
    return this.taskRow(id, state)?.alone ?? null;
  }
  isAlone(id: number | null, state = this.s): boolean {
    return this.aloneRole(id, state) !== null;
  }
  // One role with no folder: a plain conversation with no Changes, Browser or @ list.
  isBare(id: number | null, state = this.s): boolean {
    const row = this.taskRow(id, state);
    return !!row?.alone && row.no_folder;
  }
  private olderCursor(state: AppState): number | null {
    return state.older.pages === 0 ? state.home?.next_before ?? null : state.older.cursor;
  }
  hasOlderTasks(state = this.s): boolean {
    return this.olderCursor(state) !== null;
  }
  canAct(state = this.s): boolean {
    return state.opened && !state.busy && !state.closing;
  }
  // Why a control that needs canAct is off, for its tip (E82).
  whyNot(state = this.s): string | undefined {
    if (state.closing) return "Bremen is quitting";
    if (!state.opened) return "Bremen is opening its data";
    if (state.busy) return "Saving the last change";
    return undefined;
  }
  // The name a project goes by: the user's, else its folder's.
  projectName(path: string | null): string {
    if (!path) return "No folder";
    return this.s.home?.project_preferences[path]?.display_name ?? (basename(path) || path);
  }
  savedTeams(state = this.s): ExecutionSnapshot[] {
    return state.crews?.crews.flatMap((crew) => (crew.kind === "team" ? [crew.value] : [])) ?? [];
  }
  // Models a role or chat can pick. Antigravity runs no roles here.
  modelChoices(state = this.s): ModelCapability[] {
    return (state.crews?.models ?? []).filter((c) => c.model.provider !== "antigravity");
  }
  // The Lead's role; every new team starts with it. It cannot be deleted or
  // renamed, and no other role can take its name.
  leadRoleReference(state = this.s): RoleReference | null {
    return this.roleList(state).find((r) => r.definition.name === "Lead")?.reference ?? null;
  }
  // Who works on a new task. A remembered team or role that no longer exists
  // falls back to Auto, the default when nothing was chosen.
  whoChoice(state = this.s): Who | null {
    const who = state.newChoice;
    if (state.crews === null && who.kind !== "auto") return null;
    if (who.kind === "team" && !this.savedTeams(state).some((t) => t.reference.id === who.id)) return AUTO;
    if (who.kind === "role" && !this.roleList(state).some((r) => r.reference.id === who.id)) return AUTO;
    return who;
  }
  roleList(state = this.s): RoleRevision[] {
    return state.crews?.crews.flatMap((crew) => (crew.kind === "role" ? [crew.value] : [])) ?? [];
  }

  // ---- Usage ---------------------------------------------------------------

  // Snapshots retain earlier accounts. Provider summaries show only accounts
  // in the connected catalog; task questions can still read their own account.
  activeUsage(state = this.s): ProviderUsage[] {
    const now = Date.now();
    const catalog = state.home?.catalog ?? [];
    const readings = (state.home?.usage ?? [])
      .filter((usage) => catalog.some((row) => {
        const model = (row as { model?: { provider?: string; account?: string } } | null)?.model;
        return model?.provider === usage.provider && model.account === usage.account;
      }))
      .map((usage) => restarted(usage, now));
    // A first read can fail before there is a saved window to retry.
    for (const account of this.usage.scheduled(state)) {
      if (!account.windows.length && !readings.some(r => r.provider === account.provider && r.account === account.account)) readings.push(account);
    }
    return readings;
  }
  // Home reports failures after a read starts. A rejected start has no Home reply.
  private readonly usageStartErrors = new Map<string, string>();
  // The shared rule for every usage screen: read again what is older than the
  // fresh age, or everything shown when the user asks. Reads run in the
  // background and never mark the model busy.
  refreshUsage(usages: readonly ProviderUsage[], force = false): void {
    if (!this.s.opened || this.s.closing) return;
    for (const [key, account] of this.usage.due(this.s, usages, force)) {
      this.set({ usageAsked: [...this.s.usageAsked, key] });
      this.backgroundHome(requests.refreshUsage(account.provider, account.account))
        .then(() => { this.usageStartErrors.delete(key); }, error => {
          if (this.scheduledAccount(key)) this.usageStartErrors.set(key, message(error));
        })
        .finally(() => {
          this.set({ usageAsked: this.s.usageAsked.filter((k) => k !== key) });
          this.scheduleRefresh();
        });
    }
  }
  private scheduledAccount(key: string): boolean {
    return this.usage.scheduled(this.s).some(a => usageKey(a.provider, a.account) === key);
  }
  usageReadHelp(usage: ProviderUsage): string {
    return this.usageStartErrors.get(usageKey(usage.provider, usage.account))
      ?? this.s.home?.usage_failures?.find((f) => f.provider === usage.provider && f.account === usage.account)?.reason ?? "";
  }
  // The saved ceiling for a provider window, from the policy snapshot. Ceilings
  // are kept per account, and older ones carry none.
  cap(provider: string, account: string | null, window: string): number | null {
    return this.s.home?.policy.windows.find((w) => w.provider === provider && w.window === window
      && (account === null || w.account == null || w.account === account))?.percent ?? null;
  }
  // The windows the sidebar domino shows. Known spans come first; a reported
  // cap remains visible without a duration. Uncapped, duration-free meters
  // such as usage credits stay in the popover.
  sharedWindows(usage: ProviderUsage): MeasuredWindow[] {
    return usage.windows.filter(measured)
      .filter((w) => w.scope == null && ((w.duration_minutes ?? 0) > 0 || this.cap(usage.provider, usage.account, w.window) !== null))
      .sort((a, b) => (a.duration_minutes ?? Infinity) - (b.duration_minutes ?? Infinity));
  }
  // The first connected account's reading for each platform, in Home's order:
  // the sidebar's usage lines and the menu bar's.
  platformUsage(usage: readonly ProviderUsage[]): ProviderUsage[] {
    const lines = new Map<string, ProviderUsage>();
    for (const reading of usage) {
      if (lines.has(reading.provider)) continue;
      const first = this.accounts(reading.provider)[0]?.account;
      lines.set(reading.provider, usage.find((u) => u.provider === reading.provider && u.account === first) ?? reading);
    }
    return [...lines.values()];
  }
  // Red once a window reaches its cap, amber past 70%, else the ink.
  usageTone(reading: ProviderUsage, windows: readonly MeasuredWindow[]): "over" | "warn" | "" {
    if (windows.some((w) => usageOver(w.used_percent, this.cap(reading.provider, reading.account, w.window)))) return "over";
    return windows.some((w) => w.used_percent > USAGE_WARN_FROM) ? "warn" : "";
  }
  // The menu bar also needs time changes while the window is hidden.
  // Use the existing refresh timer without requesting new readings.
  private publishStatus(home: HomeReply): void {
    const now = Date.now();
    const readings = this.activeUsage();
    const { tasks, nextChange } = menuBarTasks(home, now);
    let next = nextChange;
    for (const reading of readings) {
      for (const window of reading.windows) {
        if (!measured(window)) continue;
        const fade = usageStaleAt(window.observed_ms);
        if (fade > now) next = Math.min(next, fade);
        if (window.resets_ms != null && window.resets_ms > now) next = Math.min(next, window.resets_ms);
      }
    }
    const statusChangeAt = Number.isFinite(next) ? next : null;
    if (statusChangeAt !== this.s.statusChangeAt) {
      this.set({ statusChangeAt });
      this.scheduleRefresh();
    }
    const usage: MenuBarUsage[] = this.platformUsage(readings).flatMap((reading) => {
      const windows = this.sharedWindows(reading).slice(0, 2);
      if (windows.length === 0) return [];
      return [{
        name: providers.name(reading.provider) + (staleMeter(windows) ? " (last known)" : ""),
        tone: this.usageTone(reading, windows),
        windows: windows.map((w) => Math.min(100, Math.max(0, w.used_percent))),
      }];
    });
    void native.setStatus(home.response_needed, (home.active_tasks ?? 0) > 0, tasks, usage);
  }
  // Connected accounts of a usage provider (openai, anthropic, google).
  accounts(provider: string): ClientConfiguration[] {
    return (this.s.home?.clients ?? []).filter((c) => providers.usage(c.provider) === provider && c.account != null);
  }
  // What keeps a usage provider's account (anthropic, openai) from running now:
  // its saved client, the problem and the short name the sidebar and model
  // choosers show. null while it works.
  accountProblem(usageProvider: string, account: string): { client: ClientConfiguration; problem: ConnectionProblem; title: string } | null {
    const state = this.s;
    const client = state.home?.clients.find((c) => providers.usage(c.provider) === usageProvider && c.account === account);
    if (!client) return null;
    const problem = connectionProblem(state, client.provider, client);
    if (!problem) return null;
    const cli = providers.info(client.provider)?.cli_name ?? providers.name(usageProvider);
    return { client, problem, title: connectionProblemTitle(problem.failure, cli) };
  }
  // Models a newer CLI copy adds, for the model choosers (E61). Picking one
  // asks for the update while automatic updates are off; otherwise it waits
  // for no role of that CLI to be working. A release that failed Bremen's
  // check offers no Update.
  waitingModels(state = this.s): WaitingModel[] {
    const automatic = state.home?.cli_auto_update ?? true;
    return providers.connections.flatMap((info) => {
      const copy = info.cli;
      if (!copy || (!copy.ready && !copy.unverified)) return [];
      const reason = newerCliReason(copy, info.cli_name, automatic);
      const update = !copy.ready || automatic || copy.requested ? undefined : () => this.updateCli(info.provider);
      return copy.new_models.map(({ model }) => ({ model, reason, ...(update ? { update } : {}) }));
    });
  }
  // That short name alone, for a model chooser's greyed rows.
  readonly accountProblemTitle = (usageProvider: string, account: string): string | null =>
    this.accountProblem(usageProvider, account)?.title ?? null;
  // The name a user gave an account; the CLI's own login has none.
  accountLabel(provider: string, account: string): string {
    return this.s.home?.clients.find((c) => providers.usage(c.provider) === provider && c.account === account)?.label ?? "Default";
  }

  // ---- Opening, visibility and the refresh schedule --------------------------

  async open(resetDrafts = false): Promise<void> {
    if (this.s.busy || this.s.opened || this.s.closing) return;
    // Busy from the start, so a second open while the shell answers sends nothing.
    this.set({ error: null, busy: true });
    const boot = await native.bootstrap();
    if (!boot) {
      this.set({ busy: false, startupFailure: { text: "The app host isn't available", detail: null } });
      return;
    }
    try {
      const [home, marks] = await Promise.all([
        call(requests.open(boot.dataDirectory)), native.defaultsGet("seenActivity").catch(() => null),
      ]);
      let seen: Record<string, number> = {};
      if (resetDrafts) void native.defaultsSet("seenActivity", "{}");
      else if (marks) {
        try {
          const saved = JSON.parse(marks);
          if (saved && typeof saved === "object" && !Array.isArray(saved)) seen = saved;
        } catch { /* Unreadable marks leave finished tasks unread. */ }
      }
      this.finishedRequest();
      const damaged = () => this.set({
        error: "Some drafts or review comments could not be fully restored. Check your messages and attachments before sending.",
        errorOpensSettings: false,
      });
      const drafted = this.drafts.open(boot.dataDirectory, resetDrafts, () => {
        this.set({ error: "Local storage unavailable. Drafts and review marks may be lost when you close this window.", errorOpensSettings: false });
      }, damaged, Object.keys(seen).map(Number));
      const pending = readTaskState<unknown>("connecting");
      if (Array.isArray(pending)) {
        for (const provider of pending) {
          if (typeof provider === "string") this.connecting.set(provider, "resume");
        }
      }
      const saved = readTaskState<NewDraft>("new");
      if (saved !== null) {
        const { newRequest, newChoice, project, base, attachmentDraftID } = saved;
        const folder = typeof project === "string";
        const draft = typeof attachmentDraftID === "string" && attachmentDraftID.length > 0;
        const choice = matches(Who, newChoice);
        if (!folder || !draft || !choice || typeof newRequest !== "string" || typeof base !== "string") damaged();
        if (draft) this.attachmentDraftID = attachmentDraftID;
        if (folder && choice) this.pickedWho.set(project, newChoice);
        this.set({
          choicesMade: saved.choicesMade === true || (saved.choicesMade === undefined && !!base),
          newRequest: typeof newRequest === "string" ? newRequest : "",
          newAttachments: draft ? validItems(saved.newAttachments, attachment, damaged) : [],
          newChoice: choice ? newChoice : AUTO, project: folder ? project : "",
          base: folder && typeof base === "string" ? base : "",
        });
      }
      this.set({ opened: true, dataDirectory: boot.dataDirectory, startupFailure: null, drafted, seen });
      this.prunePurgedTasks();
      if (this.s.newAttachments.length) this.checkDraftAttachments();
      this.updateHome(home);
      if (home.clients.length === 0) this.set({ firstRun: "subscriptions", screen: "settings", settingsSection: "subscriptions", floatNew: false });
      this.refreshUsage(this.usage.scheduled(this.s), true);
      // The reply is Home, storage included; only a task being created reads on.
      this.requestRefresh(Scope.task);
      this.openPendingNotificationTask();
    } catch (error) {
      this.finishedRequest();
      this.set({ startupFailure: { text: message(error), detail: error instanceof NativeFailure ? error.detail.startup ?? null : null } });
    }
  }
  // After damaged or newer data: moves the task store aside, deleting nothing,
  // and opens again on an empty one. Resolves with the folder the data went to.
  async startEmpty(): Promise<string | null> {
    if (this.s.busy || this.s.opened) return null;
    // Busy first, as open is, so a second press sends nothing.
    this.set({ busy: true });
    try {
      const boot = await native.bootstrap();
      if (!boot) throw new Error("The app host isn't available");
      const { moved_to } = await call(requests.startEmpty(boot.dataDirectory));
      this.set({ busy: false });
      await this.open(true);
      return moved_to;
    } catch (error) {
      this.set({ busy: false, startupFailure: { text: message(error), detail: null } });
      return null;
    }
  }


  // The window was shown or hidden, or the app changed activity.
  visibility(visible: boolean, active: boolean): void {
    const { visible: wasVisible, active: wasActive } = this.s;
    this.set({ visible, active });
    if (visible && !wasVisible) this.shown();
    else if (!visible && wasVisible) this.detached();
    // Switching apps leaves the window visible. Home starts the folder probe.
    else if (visible && active && !wasActive) this.requestRefresh(Scope.home);
    else this.scheduleRefresh();
  }
  private shown(): void {
    if (!this.s.opened) return;
    this.refreshHome();
    // Each pane reattaches its view and catches its thread up, so the reader
    // keeps their place, folds, find and terminal.
    if (!this.openPendingNotificationTask()) {
      if (this.s.busy) this.reattachRequested = true;
      else for (const pane of this.s.panes) pane.reattach();
    }
    // Home carries storage too, and is already on its way.
    this.requestRefresh(Scope.task);
  }
  private detached(): void {
    this.folderFiles.clear();
    for (const pane of this.s.panes) pane.detach();
    void call(requests.detach()).catch(() => {});
  }
  private finishedRequest(): void {
    // Let the reply and any chained requests settle before resuming work
    // that was blocked by this request.
    queueMicrotask(() => {
      this.saveCrewDraft();
      this.continueConnections();
    });
    this.set({ busy: false });
    if (this.pendingNotificationTask !== null) {
      // Let the completion apply its result and enqueue any chained writes first.
      queueMicrotask(() => this.openPendingNotificationTask());
    } else if (this.reattachRequested && this.s.visible && !this.s.closing) {
      this.reattachRequested = false;
      this.refreshHome();
      for (const pane of this.s.panes) pane.reattach();
    }
    this.scheduleRefresh();
  }

  changed(change: CoreChange): void {
    if (change.scopes & Scope.terminal) terminalChanged(change.tasks);
    if (change.scopes & Scope.all) this.requestRefresh(change.scopes, change.tasks);
  }
  // Tasks null: every pane reads its task again.
  private requestRefresh(scopes: number, tasks: readonly number[] | null = null): void {
    if (this.s.closing) return;
    // A hint that arrives while Open is answering may postdate its reply, so
    // it is kept and read once the app opens.
    if (scopes & Scope.home) this.homeRefresh.needed = true;
    if (scopes & Scope.storage) this.storageRefresh.needed = true;
    if (!this.s.opened) return;
    if (scopes & Scope.task) {
      // A task being created has no pane yet.
      this.creationPoll.poll();
      for (const pane of this.s.panes) if (tasks === null || tasks.includes(pane.id)) pane.requestRefresh();
    }
    this.scheduleRefresh();
  }
  private scheduleRefresh(): void {
    const s = this.s;
    if (!s.opened || s.closing || s.busy) return;
    const deadlines = RefreshTimer.due([this.homeRefresh, this.storageRefresh]);
    const usage = this.usage.next(this.s);
    if (usage !== null) deadlines.push(usage);
    if (s.statusChangeAt !== null) deadlines.push(performance.now() + s.statusChangeAt - Date.now());
    // At most one outstanding read of each scope. Failed reads back off
    // independently; a missing task view cannot freeze the app summary.
    this.refreshTimer.schedule(deadlines, () => {
      const s = this.s;
      if (!s.opened || s.closing || s.busy) return;
      if (s.home && s.statusChangeAt !== null && s.statusChangeAt <= Date.now()) this.publishStatus(s.home);
      if (s.visible && s.active) this.refreshUsage(this.usage.scheduled(this.s));
      if (this.homeRefresh.ready) this.readHome();
      if (this.storageRefresh.ready) this.readStorage();
      this.scheduleRefresh();
    });
  }
  private storageUpdated(): void {
    this.prunePurgedTasks();
    this.refreshTrash();
  }
  private saveSeen(seen: Record<string, number>): void {
    this.set({ seen });
    void native.defaultsSet("seenActivity", JSON.stringify(seen));
  }
  private markShownFinishes(): void {
    const changes = this.showing().map(id => this.taskRow(id))
      .filter((task): task is TaskRow => !!task && unreadFinish(task, this.s.seen));
    if (!changes.length) return;
    const seen = { ...this.s.seen };
    for (const task of changes) seen[task.id] = task.last_activity_ms ?? 0;
    this.saveSeen(seen);
  }
  // Home omits older pages, Archive and Trash. Only the store can confirm a purge.
  private prunePurgedTasks(): void {
    const candidates = this.drafts.purgeCandidates();
    const ids = [...candidates].filter(Number.isSafeInteger);
    if (!ids.length) return;
    void call(requests.missingTaskIds(ids)).then(missing => {
      if (this.s.closing || candidates !== this.drafts.purgeCandidates()) return;
      let seen: Record<string, number> | undefined;
      for (const id of missing) {
        if (!candidates.has(id)) continue;
        this.drafts.forget(id);
        this.markDrafted(id);
        if (id in this.s.seen) {
          seen ??= { ...this.s.seen };
          delete seen[id];
        }
      }
      if (seen) this.saveSeen(seen);
    }, () => {}); // Keep everything on read failure. The next storage change retries.
  }
  private readStorage(): void {
    this.storageRefresh.begin();
    const order = this.beginRead();
    call(requests.storage()).then(
      (value) => {
        this.storageRefresh.finish(true);
        if (this.s.closing) return;
        this.applyStorage(value, order);
        this.storageUpdated();
      },
      () => this.storageRefresh.finish(false),
    ).finally(() => this.scheduleRefresh());
  }
  // An older page keeps its own cursor. Carry rows pushed off the first
  // page across that boundary, even if the next page is still in flight.
  private olderAfterHome(home: HomeReply): OlderTasks {
    const { home: previous, older } = this.s;
    const boundary = home.next_before;
    // Open panes still need their role and folder even without a loaded page.
    const displaced = previous && boundary != null && boundary !== previous.next_before
      ? previous.tasks.filter(row => row.id < boundary && (older.pages || older.pending || this.pane(row.id))) : [];
    if (!displaced.length && !older.rows.length) return older;
    const rows = currentRows(displaced.length ? mergeRows(older.rows, displaced) : older.rows, home);
    // With no overlap the intervening rows have never been fetched.
    return displaced.length > 0 && displaced.length === previous?.tasks.length
      ? { rows, pages: 0, cursor: null, pending: null }
      : { ...older, rows };
  }
  private async backgroundHome(request: NativeRequest<HomeReply>): Promise<void> {
    const order = this.beginRead();
    const home = await call(request);
    if (!this.s.closing) this.updateHome(home, order);
  }
  private hasNewDraft(state = this.s): boolean {
    return !!(state.choicesMade || state.newRequest || state.newAttachments.length);
  }
  private writingTask(): boolean {
    return this.hasNewDraft() || this.s.importing.includes("new");
  }
  private updateHome(home: HomeReply, order = this.beginRead()): void {
    if (order < this.homeOrder) return;
    this.homeOrder = order;
    const wasMissing = this.folderMissing(this.s.project);
    const defaultsChanged = !sameJSON(this.s.home?.default_accounts, home.default_accounts);
    providers.connections = home.connections ?? [];
    this.set({ home, storage: this.storageSnapshot(home.storage, order), older: this.olderAfterHome(home) });
    for (const key of this.usageStartErrors.keys()) {
      if (!this.scheduledAccount(key)) this.usageStartErrors.delete(key);
    }
    this.continueConnections();
    const writing = this.writingTask();
    // Invalidate the old Git information when a folder disappears, even if
    // the user explicitly selected it. A returning folder needs a fresh read.
    const project = writing || this.newTaskFloats() ? this.s.project : home.new_task_defaults?.project ?? this.s.project;
    if (!writing && project === this.s.project) {
      this.set({ newChoice: this.choiceForProject(project) });
    }
    if (project !== this.s.project || wasMissing !== this.folderMissing(project)
        || (project && !this.s.projectInfo && !this.s.projectError && !this.folderMissing(project))) {
      this.selectProject(project, false);
    }
    if (defaultsChanged) for (const pane of this.s.panes) pane.refreshTeam();
    // The Dock badge and the menu bar item count tasks waiting for the user;
    // running work keeps the Mac awake and shows in the menu bar item.
    this.publishStatus(home);
    this.notify(home);
  }
  // A task that starts waiting, finishes or fails posts a notification; one
  // on screen is read out instead. The body waits for the task's records when
  // they can say more, and keeps its plain line when they cannot be read.
  private notify(home: HomeReply): void {
    this.notificationsSeen(home);
    const alerts = this.alerts.update(home.notification_tasks, home.notifications, this.showing(), this.s.active);
    if (alerts.length === 0) return;
    const post = (original: typeof alerts[number], recap?: TaskRecap) => {
      const status = original.recapStatus;
      const alert = status ? this.alerts.take(original, this.s.home) : original;
      if (!alert || this.s.closing || (alert.shown && (!this.s.active || !this.showing().includes(alert.task)))) return;
      let body = alert.body;
      if (status && recap) body = TaskAlerts.recorded(status, recap) ?? body;
      else if (status?.reason === "question") {
        const row = this.taskRow(alert.task);
        if (row) body = TaskAlerts.question(status, row.alone?.name ?? "Lead");
      }
      if (alert.shown) this.announce(`${alert.title}: ${body}`);
      else void native.notify(alert.task, alert.title, body, alert.sound);
    };
    const waiting: typeof alerts = [];
    for (const alert of alerts) {
      if (alert.recapStatus && waiting.length < RECAPS_AT_ONCE) waiting.push(alert);
      else post(alert);
    }
    if (!waiting.length) return;
    call(requests.taskRecaps(waiting.map(a => a.task))).then(
      list => { for (const alert of waiting) post(alert, list.find(r => r.task_id === alert.task)); },
      () => { for (const alert of waiting) post(alert); },
    );
  }
  refreshHome(): void {
    if (!this.s.opened || this.s.closing) return;
    this.homeRefresh.needed = true;
    if (!this.homeRefresh.inFlight) this.readHome();
  }
  private readHome(): void {
    // Home includes storage. Only claim notices already due when this read starts.
    const storage = this.storageRefresh.ready;
    if (storage) this.storageRefresh.begin();
    this.homeRefresh.begin();
    const order = this.beginRead();
    const reload = this.reloadPages;
    this.reloadPages = false;
    const finish = (home?: HomeReply) => {
      this.homeRefresh.finish(true);
      if (storage) this.storageRefresh.finish(true);
      if (this.s.closing) return;
      if (home) this.updateHome(home, order);
      if (reload) this.reloadOlderTasks();
      if (storage) this.storageUpdated();
    };
    call(requests.home()).then(
      finish,
      (error) => {
        if (order < this.homeOrder) return finish();
        this.reloadPages ||= reload;
        this.homeRefresh.finish(false);
        // The independent storage read can still succeed, even after a cancelled quit.
        if (storage) {
          this.storageRefresh.inFlight = false;
          this.storageRefresh.needed = true;
        }
        if (!this.s.closing) this.failed(error);
      },
    ).finally(() => this.scheduleRefresh());
  }
  loadOlderTasks(): void {
    if (this.s.older.pending) return;
    this.readOlderPage(() => {});
  }
  // Trash and restore change which tasks the loaded pages hold; read them again.
  private reloadOlderTasks(): void {
    const pages = this.s.older.pages + Number(this.s.older.pending !== null);
    if (pages === 0 && !this.s.older.rows.length) return;
    const rows = this.s.older.rows.filter(row => this.pane(row.id));
    this.set({ older: { rows, cursor: null, pages: 0, pending: null } });
    const next = (left: number) => { if (left > 0) this.readOlderPage(() => next(left - 1)); };
    next(pages);
  }
  private readOlderPage(done: () => void): void {
    const { older, home } = this.s;
    const cursor = this.olderCursor(this.s);
    if (!this.s.opened || this.s.closing || cursor === null) return;
    const pending = Symbol();
    this.set({ older: { ...older, pending } });
    call(requests.olderTasks(cursor)).then(
      (page) => {
        if (this.s.older.pending !== pending) return;
        const incoming = home === this.s.home ? page.tasks : currentRows(page.tasks, this.s.home);
        this.set({
          older: {
            rows: mergeRows(this.s.older.rows, incoming), cursor: page.next_before, pages: older.pages + 1, pending: null,
          },
        });
        done();
      },
      (error) => {
        if (this.s.older.pending !== pending) return;
        this.set({ older: { ...this.s.older, pending: null } });
        this.failed(error);
      },
    );
  }

  // ---- Screens -------------------------------------------------------------

  setScreen(screen: Screen): void {
    this.set({ screen, floatNew: false });
  }
  // Teams with the saved team `id` open.
  openTeam(id: number): void {
    this.set({ screen: "teams", teamsOpen: id, floatNew: false });
  }
  // Teams took the team to open.
  teamOpened(): void {
    if (this.s.teamsOpen !== null) this.set({ teamsOpen: null });
  }
  toggleSidebar(): void {
    const hidden = !this.s.sidebarHidden;
    this.set({ sidebarHidden: hidden });
    remember(SIDEBAR_HIDDEN, hidden);
  }
  openSettings(section: SettingsSection = this.s.settingsSection): void {
    this.set({ screen: "settings", settingsSection: section, floatNew: false });
  }
  // E86's Choose a folder: the folder step on the New task screen.
  chooseFirstFolder(): void {
    this.set({ firstRun: "folder", screen: "newTask", floatNew: false });
  }
  // E87's Use this folder: New task opens in it.
  useFirstFolder(path: string): void {
    this.set({ firstRun: null });
    this.selectProject(path);
  }
  canStartNewTask(state = this.s): boolean {
    return state.opened && !state.closing
      && (state.firstRun !== "subscriptions" || (state.home !== null && state.home.clients.some(workingAccount)));
  }
  // New task from anywhere, by button or ⌘N: no request and the default branch,
  // with the last team, in the given folder ("" for none) or else the last one.
  // Over a task the composer floats in that task's folder and the task stays;
  // anywhere else the New task screen opens. Asked again while a new task is
  // being written, it keeps the draft and puts the cursor back in its box.
  startNewTask(project?: string): void {
    if (!this.canStartNewTask()) {
      if (this.s.opened && !this.s.closing) this.openSettings("subscriptions");
      return;
    }
    if (this.s.creation?.state === "failed" && this.s.creation.retained_task_id == null) this.dismissCreation();
    if (this.newTaskOpen()) {
      if (project !== undefined) this.selectProject(project);
      this.set({ newTaskAsked: this.s.newTaskAsked + 1 });
      return;
    }
    const writing = this.writingTask();
    const over = this.currentTaskId();
    this.set({ ...(writing ? {} : { base: "" }), ...(over !== null ? { floatNew: true } : { screen: "newTask" as const }) });
    const current = writing ? undefined : this.taskRow(over);
    const folder = project ?? (current?.no_folder ? "" : current?.project);
    if (folder !== undefined && (project !== undefined || folder !== this.s.project)) this.selectProject(folder, project !== undefined);
  }
  // A new task is being written: its screen, the empty window's, or the floating composer.
  newTaskOpen(state = this.s): boolean {
    return state.screen === "newTask" || (state.screen === "work" && !this.focused(state)) || this.newTaskFloats(state);
  }
  // The floating composer shows only over a task; leaving the task screen hides it.
  newTaskFloats(state = this.s): boolean {
    return state.floatNew && this.currentTaskId(state) !== null;
  }
  // The note appears already filled, which VoiceOver would not read, so it is
  // also read out.
  setNote(note: SidebarNote | null): void {
    this.set({ note });
    if (note) this.announce(note.kind === "started" ? `Started ${note.name}` : note.kind === "archived" ? `Archived ${note.name}` : `${note.name} moved to Trash`);
  }
  closeNewTask(): void {
    this.set({ floatNew: false });
  }
  setNewRequest(text: string): void {
    this.set({ newRequest: text });
  }
  setNewChoice(choice: Who): void {
    this.pickedWho.set(this.s.project, choice);
    this.set({ newChoice: choice, choicesMade: true });
  }
  startingBranch(state = this.s) {
    return state.projectInfo?.git?.branches.find(b => state.base ? b.reference === state.base : b.default);
  }
  missingBase(state = this.s): boolean {
    return !!(state.projectInfo?.git && state.base && !this.startingBranch(state));
  }
  setBase(base: string): void {
    this.set({ base, choicesMade: true });
  }

  private choiceForProject(path: string): Who {
    const home = this.s.home;
    return this.pickedWho.get(path) ?? home?.project_preferences[path]?.who ?? home?.new_task_defaults?.who ?? AUTO;
  }
  // Read the project's branches; a new project starts from its default branch.
  selectProject(path: string, chosen = true): void {
    if (this.projectRead?.path === path && !this.folderMissing(path)) {
      if (chosen) this.set({ choicesMade: true });
      return;
    }
    this.projectRead = null;
    if (this.s.projectError && (this.s.project !== path || this.folderMissing(path))) this.dismissError();
    this.set({
      project: path, choicesMade: chosen || this.s.choicesMade, projectInfo: null,
      ...(this.s.project !== path ? { base: "", newChoice: this.choiceForProject(path) } : {}),
    });
    this.readProject(path);
  }
  private readProject(path: string, created = false): void {
    // A folder that is gone has nothing to read; the folder chip says so.
    if (!this.s.opened || this.s.closing || path === "" || this.folderMissing(path)) return;
    // A → B → A must not let the first A overwrite the new choice.
    const read = { path };
    this.projectRead = read;
    const current = () => this.projectRead === read && this.s.project === path && !this.s.closing && !this.folderMissing(path);
    call(requests.projectInfo(path)).then(
      (info) => {
        if (!current()) return;
        this.projectRead = null;
        if (this.s.projectError) this.dismissError();
        this.set({ projectInfo: info });
      },
      (error) => {
        if (!current()) return;
        showFailure(error, patch => this.set({ ...patch, projectError: true,
          error: created ? "Git is ready, but Bremen couldn’t read the branches. " + patch.error : patch.error,
        }));
        // Ask again once the user has answered macOS.
        if (error instanceof NativeFailure && error.detail.folderAccess === "pending") {
          setTimeout(() => {
            if (!current()) return;
            this.projectRead = null;
            this.readProject(path, created);
          }, 2000);
        } else this.projectRead = null;
      },
    );
  }
  // Setup and reading branches are separate. A failed read must never repeat setup.
  setUpGit(path: string, token: string): void {
    const setup = this.s.projectInfo?.setup;
    if (this.s.project !== path || setup?.kind !== "new" || setup.token !== token) return;
    const refresh = (created: boolean) => {
      if (this.s.project !== path) return;
      this.projectRead = null;
      this.set({ projectInfo: null });
      this.readProject(path, created);
    };
    this.submit(requests.setUpGit(path, token), {
      formError: error => {
        if (this.s.projectInfo?.setup === setup) this.set({ error, errorOpensSettings: false });
      },
      onFailure: () => refresh(false),
    }, () => refresh(true));
  }
  // Without a folder the task works in one Bremen makes for it.
  selectNoFolder(): void {
    this.selectProject("");
  }
  // Git and the branch for the first run's folder rows; a failed read shows none.
  folderHeads(paths: readonly string[]): Promise<readonly FolderHead[]> {
    return paths.length === 0 ? Promise.resolve([]) : call(requests.folderHeads(paths)).catch(() => []);
  }
  askForFolder(): Promise<string | null> {
    return native.pickFolder();
  }
  async pickFolder(): Promise<void> {
    const path = await this.askForFolder();
    if (path) this.selectProject(path);
  }
  // A saved folder that was gone at the last Home read: moved, deleted or on
  // an unplugged volume. It comes back on its own when the folder does.
  folderMissing(path: string, state: Pick<AppState, "home"> = this.s): boolean {
    return state.home?.folder_missing.includes(path) ?? false;
  }
  // Points a missing folder's project at where it moved; its tasks keep the old path.
  // New task's folder follows it, as the core's default does, without pinning
  // a choice the user never made.
  async locateProject(project: string): Promise<void> {
    const to = await this.askForFolder();
    if (!to) return;
    this.submit(requests.relocateProject(project, to), {}, (home) => {
      const picked = this.pickedWho.get(project);
      if (picked) {
        this.pickedWho.delete(project);
        this.pickedWho.set(to, picked);
      }
      // Locate moves the same draft. Validate its branch at the new path.
      if (this.s.project === project) this.set({ project: to, projectInfo: null });
      this.updateHome(home);
    });
  }
  // Takes a folder out of New task's list; its tasks stay in the sidebar.
  removeProject(project: string): void {
    this.submit(requests.removeProject(project), {}, (home) => {
      this.updateHome(home);
      if (this.s.project === project) this.selectProject("", false);
    });
  }

  // ---- Panes ----------------------------------------------------------------

  openNotificationTask(id: number): void {
    if (this.s.closing) return;
    this.pendingNotificationTask = id;
    this.openPendingNotificationTask();
  }
  private openPendingNotificationTask(): boolean {
    const id = this.pendingNotificationTask;
    if (!this.s.opened || !this.s.visible || this.s.busy || this.s.closing || id === null) return false;
    this.pendingNotificationTask = null;
    // A link may name a task that doesn't exist or is in the Trash.
    if (this.s.home && !this.s.home.notification_tasks.some((row) => row.id === id)) return false;
    this.reattachRequested = false;
    void this.openListedTask(id);
    return true;
  }
  // Opens a task from the sidebar, a shortcut or a link. A pane already
  // showing it takes focus, including on return from another screen. Only
  // reselecting the currently visible task starts fresh at the Lead conversation.
  openTask(id: number, prepare = false): void {
    if (this.s.busy || this.s.closing) return;
    const shown = this.s.panes.findIndex((pane) => pane.id === id);
    if (shown !== -1 && this.currentTaskId() !== id) return this.focusPane(shown);
    this.showInPane(this.s.focus, id, prepare);
  }
  // A role line under a task in the sidebar: the task, with that call's tab.
  openTaskCall(id: number, attempt: number): void {
    this.openTask(id);
    const pane = this.focused();
    if (pane?.id === id) pane.openCall(attempt);
  }
  // ⌥-click or Open in Split View: the task opens in the right pane.
  openInSplit(id: number, prepare = false): void {
    if (this.s.busy || this.s.closing) return;
    const panes = this.s.panes;
    const shown = panes.findIndex((pane) => pane.id === id);
    if (panes.length === 0 || (panes.length === 1 && shown === 0)) return this.openTask(id, prepare);
    if (shown !== -1) return this.focusPane(shown);
    this.showInPane(1, id, prepare);
  }
  // A sidebar row dropped on the left (0) or right (1) half of the task panes.
  // With one pane, either half opens the split on that side. With two, the
  // half's pane shows the task; a task already in the other pane trades places.
  dropTask(id: number, side: 0 | 1, prepare = false): void {
    if (this.s.busy || this.s.closing) return;
    const panes = this.s.panes;
    if (panes.length === 0 || this.s.screen !== "work") return this.openTask(id, prepare);
    const shown = panes.findIndex((pane) => pane.id === id);
    if (shown !== -1 && (shown === side || panes.length === 1)) return this.focusPane(shown);
    if (shown !== -1) return this.setPanes([panes[1]!, panes[0]!], side);
    if (panes.length === 2 || side === 1) return this.showInPane(side, id, prepare);
    // Left of the one pane: it moves right.
    const pane = new TaskView(this, id);
    this.setPanes([pane, ...panes], 0);
    pane.open(prepare);
  }
  focusPane(index: number): void {
    if (index === this.s.focus || !this.s.panes[index]) {
      if (this.s.screen !== "work") this.set({ screen: "work" });
      return;
    }
    this.set({ focus: index, screen: "work" });
  }
  // The other pane takes the window.
  closePane(index: number): void {
    const pane = this.s.panes[index];
    if (!pane || this.s.panes.length < 2) return;
    void call(requests.closeView(pane.id)).catch(() => {});
    this.dropPane(pane.id);
  }
  private setPanes(panes: readonly TaskView[], focus: number, screen: Screen = this.s.screen): void {
    const split = panes.length > 1;
    if (split !== this.s.panes.length > 1) void native.setSplit(split);
    // With no task left, the floating composer has nothing to float over.
    this.set({ panes, focus, screen, floatNew: this.s.floatNew && panes.length > 0 });
  }
  // A pane shows a new view of `id`, keeping its panel's place. The core
  // closes the old task's view unless the same task opens again.
  private showInPane(index: number, id: number, prepare: boolean, view?: TaskViewReply): void {
    const old = this.s.panes[index];
    old?.close();
    if (old && old.id !== id) void call(requests.closeView(old.id)).catch(() => {});
    const pane = new TaskView(this, id, old?.panel.state);
    const panes = [...this.s.panes];
    panes[index] = pane;
    this.setPanes(panes, index, "work");
    if (view) pane.adopt(view);
    else pane.open(prepare);
  }
  // Removes a task's pane; the first pane left takes the focus.
  private dropPane(id: number): void {
    const index = this.s.panes.findIndex((pane) => pane.id === id);
    if (index === -1) return;
    this.s.panes[index]!.close();
    this.setPanes(this.s.panes.filter((_, i) => i !== index), 0);
  }
  // A pane's error shows under the focused pane; one line serves the window.
  failed(error: unknown, formError?: (message: string) => void): void {
    showFailure(error, (patch) => this.set(patch), formError);
  }
  dismissError(): void {
    this.set({ error: null, errorOpensSettings: false });
  }
  // Every task poll carries the storage status; an unchanged one wakes no screen.
  private storageSnapshot(storage: StorageStatus, order: number): StorageStatus | null {
    if (order < this.storageOrder) return this.s.storage;
    this.storageOrder = order;
    return sameJSON(storage, this.s.storage) ? this.s.storage : storage;
  }
  applyStorage(storage: StorageStatus, order: number): void {
    this.set({ storage: this.storageSnapshot(storage, order) });
  }
  showDetail(detail: Detail): void {
    this.set({ detail });
  }
  closeDetail(): void {
    this.set({ detail: null });
  }

  // ---- Drafts kept per task, across panes ------------------------------------

  terminalShown(id: number): boolean {
    return this.shownTerminals.has(id);
  }
  rememberTerminal(id: number): void {
    this.shownTerminals.add(id);
  }
  rememberDraft(id: number, draft: string): void {
    this.drafts.remember(id, draft);
    this.markDrafted(id);
  }
  markDrafted(id: number): void {
    const has = this.drafts.hasInput(id);
    if (has === this.s.drafted.includes(id)) return;
    this.set({ drafted: has ? [...this.s.drafted, id] : this.s.drafted.filter((task) => task !== id) });
  }
  // ---- Actions -------------------------------------------------------------

  // Runs a state-changing request, or a chain of them; one runs at a time, and
  // quitting waits for it. Returns whether it started; settled runs once it
  // ends either way.
  private submit<Reply>(
    request: NativeRequest<Reply> | (() => Promise<Reply>), options: { formError?: (m: string) => void; settled?: () => void; onFailure?: () => void },
    success: (value: Reply) => void,
  ): boolean {
    if (this.s.busy || this.s.closing) return false;
    this.set({ busy: true, error: null, errorOpensSettings: false });
    (typeof request === "function" ? request() : call(request)).then(
      (value) => {
        options.settled?.();
        this.finishedRequest();
        if (!this.s.closing) success(value);
      },
      (error) => {
        options.settled?.();
        this.finishedRequest();
        if (!this.s.closing) {
          this.failed(error, options.formError);
          options.onFailure?.();
        }
      },
    );
    return true;
  }

  // ---- Settings-like requests ------------------------------------------------

  // Save per-window ceilings keyed by policy provider (openai, anthropic,
  // google). One request runs at a time, so providers are saved in sequence.
  setLimits(changes: readonly { provider: string; account: string | null; limits: Record<string, number> }[]): void {
    const first = changes[0];
    if (!first || this.s.closing) return;
    if (this.s.busy) {
      this.set({ error: "Usage cap not saved: another change was in progress", errorOpensSettings: false });
      return;
    }
    const client = providers.info(first.provider)?.provider ?? first.provider;
    this.submit(requests.setLimits(client, first.account ?? undefined, first.limits), {}, (home) => {
      this.updateHome(home);
      this.setLimits(changes.slice(1));
    });
  }
  setNotifications(notifications: NotificationPreferences): void {
    this.submit(requests.setNotifications(notifications), {}, (home) => this.updateHome(home));
  }
  setCliAutoUpdate(enabled: boolean): void {
    this.submit(requests.setCliAutoUpdate(enabled), {}, (home) => this.updateHome(home));
  }
  cancelCliDownload(provider: string): void {
    this.finishConnecting(provider);
    this.submit(requests.cancelCliDownload(provider), {}, (home) => this.updateHome(home));
  }
  removeCliCopy(provider: string): void {
    this.submit(requests.removeCliCopy(provider), {}, (home) => {
      this.finishConnecting(provider);
      this.updateHome(home);
    });
  }
  retryCliDownload(provider: string): void {
    this.submit(requests.retryCliDownload(provider), {}, (home) => this.updateHome(home));
  }
  updateCli(provider: string): void {
    this.submit(requests.updateCli(provider), {}, (home) => this.updateHome(home));
  }
  setTaskExtensions(enabled: boolean): void {
    this.submit(requests.setTaskExtensions(enabled), {}, (home) => this.updateHome(home));
  }
  // Progress arrives in Home on change notifications; the first cap applies
  // only to a new account and can be changed under usage limits afterwards.
  beginConnection(provider: string, account?: string, executable?: string): void {
    const settled = () => this.set({ connectionAsked: null });
    if (this.submit(requests.beginConnection({ provider, account, executable, maxPercent: 100 }), { settled, formError: message => {
      this.finishConnecting(provider);
      this.set({ error: message, errorOpensSettings: false });
    } }, (home) => this.updateHome(home))) {
      this.set({ connectionAsked: provider });
    }
  }
  // Only the provider key survives an interrupted install. Sign-in always
  // follows a fresh connection check, never a saved login result.
  private readonly connecting = new Map<string, "resume" | "install" | "check">();
  private saveInstalls(): void {
    const pending = [...this.connecting].filter(([, stage]) => stage !== "check").map(([provider]) => provider);
    writeTaskState("connecting", pending.length ? pending : null);
  }
  private finishConnecting(provider: string): void {
    const stage = this.connecting.get(provider);
    if (this.connecting.delete(provider) && stage !== "check") this.saveInstalls();
  }
  connect(provider: string, account?: string): void {
    if (this.s.busy || this.s.closing) return;
    const copy = this.s.home?.connections?.find(c => c.provider === provider)?.cli;
    if (copy && !copy.version) {
      if (account) return this.retryCliDownload(provider);
      this.connecting.set(provider, "install");
      this.saveInstalls();
      this.submit(requests.retryCliDownload(provider), { formError: message => {
        this.finishConnecting(provider);
        this.set({ error: message, errorOpensSettings: false });
      } }, home => this.updateHome(home));
      return;
    }
    this.finishConnecting(provider);
    this.connecting.set(provider, "check");
    this.beginConnection(provider, account);
  }
  private continueConnections(): void {
    const { home, busy, closing } = this.s;
    if (!home || busy || closing) return;
    for (const [provider, stage] of this.connecting) {
      if (stage === "check") {
        const check = connectionCheck(home, provider);
        if (connectionRunning(check)) continue;
        this.finishConnecting(provider);
        if (check?.stage === "failed" && check.failure?.kind === "signed_out" && !home.sign_in?.running) {
          return this.signIn(provider, check.account ?? undefined);
        }
        continue;
      }
      const copy = home.connections?.find(c => c.provider === provider)?.cli;
      if (!copy || home.clients.some(c => c.provider === provider) || (copy.failure && copy.failure.retry_at_ms == null)) {
        this.finishConnecting(provider);
      } else if (copy.version || (stage === "resume" && !copy.installing && !copy.failure)) {
        return this.connect(provider);
      }
    }
  }
  // The CLI's own sign-in; asked again while it waits, the CLI opens the browser again.
  signIn(provider: string, account?: string): void {
    this.submit(requests.signIn(provider, account), {}, (home) => this.updateHome(home));
  }
  // Task copies (E77): measuring runs in the background and storage reports it.
  async measureTaskCopies(): Promise<void> {
    const order = this.beginRead();
    this.applyStorage(await call(requests.measureTaskCopies()), order);
  }
  cleanUpTaskCopies(tasks: readonly number[], done: (removed: number) => void): void {
    this.submit(requests.cleanUpTaskCopies(tasks), {}, (reply) => {
      this.applyStorage(reply.storage, this.beginRead());
      done(reply.removed);
    });
  }
  // The diagnostics text goes to the clipboard; a failure shows as any other.
  async copyDiagnostics(): Promise<boolean> {
    if (this.s.copyingDiagnostics || this.s.closing) return false;
    this.set({ copyingDiagnostics: true });
    try {
      const { text } = await call(requests.diagnostics());
      await native.copy(text);
      return true;
    } catch (error) {
      this.failed(error);
      return false;
    } finally {
      this.set({ copyingDiagnostics: false });
    }
  }
  addAccount(provider: string): void {
    this.submit(requests.addAccount(provider), {}, (home) => this.updateHome(home));
  }
  setDefaultAccount(usageProvider: string, account: string,
    review: (missing: readonly MissingModelChoice[], accept: (choices: readonly MissingModelChoice[]) => void) => void): void {
    const change = (confirmed?: readonly MissingModelChoice[]) => this.submit(requests.setDefaultAccount(usageProvider, account, confirmed), {}, (reply) => {
      if ("missing_models" in reply) review(reply.missing_models, change);
      else this.updateHome(reply);
    });
    change();
  }
  cancelSignIn(provider: string): void {
    this.submit(requests.cancelSignIn(provider), {}, (home) => this.updateHome(home));
  }
  // A queued check stops at once; a running one when the CLI's current read returns.
  cancelConnection(provider: string): void {
    this.finishConnecting(provider);
    this.submit(requests.cancelConnection(provider), {}, (home) => this.updateHome(home));
  }
  // Without confirmed uses this only previews what removal would clear. The
  // confirmation echoes that preview; a changed setting is refused and previewed again.
  removeAccount(client: ClientConfiguration, confirmed: readonly AccountUse[] | null, preview: (uses: readonly AccountUse[]) => void = () => {}): void {
    this.submit(requests.removeAccount({
      provider: client.provider, account: client.account ?? undefined,
      profile: client.account == null ? (client.profile ?? undefined) : undefined, confirmedUses: confirmed ?? undefined,
    }), {}, (reply) => {
      this.updateHome(reply.home);
      if (reply.removed) this.refreshCrews();
      else preview(reply.uses);
    });
  }

  // ---- Task creation -----------------------------------------------------------

  requestLimitError(state = this.s): string | null {
    return messageLimitError(state.newRequest, state.home?.message_limit_bytes, "Request");
  }
  // A saved crew or Auto. The host prepares the workspace in the background.
  createTask(done: () => void): void {
    if (this.s.creation || this.requestLimitError() || this.missingBase() || this.s.importing.includes("new")) return;
    const who = this.whoChoice();
    if (!who) return;
    const { newRequest: request, project, base, newAttachments, floatNew } = this.s;
    const draft = { newRequest: request, newAttachments, project, base, newChoice: this.s.newChoice, floatNew, selection: this.selection, done };
    this.submit(requests.newTask({
      project: project === "" ? undefined : project, base: project === "" ? "" : base, who,
      request, attachments: newAttachments.map((a) => a.id),
    }), {}, (value) => {
      this.set({ creation: null });
      this.creationDone = { draft };
      this.applyCreation(value);
    });
  }
  cancelCreation(operation: string): void {
    const creation = this.s.creation;
    if (creation?.operation_id !== operation || !canStopCreation(creation)) return;
    this.submit(requests.cancelTaskCreation(creation.operation_id), {}, (value) => this.applyCreation(value));
  }
  // A failed creation stays on screen until the user closes it.
  dismissCreation(): void {
    if (this.s.creation && !creationActive(this.s.creation)) {
      this.creationDone = null;
      this.set({ creation: null });
    }
  }
  openSavedCreation(id: number): void {
    const { creation, busy, closing } = this.s;
    if (busy || closing || creation?.retained_task_id !== id || creationActive(creation)) return;
    this.dismissCreation();
    this.closeNewTask();
    this.openTask(id, this.taskRow(id)?.prepared === false);
  }
  private applyCreation(value: TaskCreation): void {
    const current = this.s.creation;
    if (current && current.operation_id !== value.operation_id) return;
    this.creationPoll.reset();
    const news = creationNews(current, value);
    if (news) this.announce(news.text, news.urgent);
    switch (value.state) {
      case "ready": {
        const pending = this.creationDone;
        if (!value.result || !pending) {
          this.set({ creation: null });
          return;
        }
        this.creationDone = null;
        const start = value.result.git_start;
        if (start && start.source === "local_fallback") {
          this.set({ startNotices: { ...this.s.startNotices, [value.result.task_id]:
            `Couldn't fetch ${start.base_branch} from the remote, so this started from the local ${start.base_branch}.` } });
        }
        this.adoptCreated(value.result, pending);
        // Cleared once the task screen has taken over, so the new task question
        // and its large mark do not come back for a frame.
        this.set({ creation: null });
        break;
      }
      case "cancelled":
        // Only a stopped retry leaves a live task. Offer its current recovery
        // choices again without turning the saved request back into a draft.
        if (value.retained_task_id == null) this.creationDone = null;
        this.set({ creation: value.retained_task_id == null ? null : value });
        break;
      default: {
        const draft = this.creationDone?.draft;
        if (draft && value.state === "failed" && value.retained_task_id != null) {
          // A saved task owns the submission even if checkout failed. A retry
          // keeps its destination but must never consume a later draft.
          this.creationDone = { origin: { selection: draft.selection, floatNew: draft.floatNew } };
          this.finishSubmittedDraft(draft, false);
        }
        this.set({ creation: value });
        // Change notifications drive polling; this only covers a missed one.
        if (creationActive(value)) this.creationPoll.schedule();
      }
    }
  }
  // Keep retries and handoffs in their own pane. A floating composer or
  // navigation after Send leaves the new task in the sidebar with Open.
  adoptCreated(value: CreatedTaskReply,
    { from, draft, origin = draft }: CreationResult & { from?: TaskView }): void {
    const index = from ? this.s.panes.indexOf(from) : this.s.focus;
    if (from && index === -1) return;
    // Home first: the pane reads from it whether a role still works alone.
    this.updateHome(value.home);
    const row = this.taskRow(value.task_id);
    const name = row ? rowTitle(row) : "New task";
    // A retry follows its task across pane swaps and never takes another pane.
    const current = origin?.selection === this.selection;
    const existing = !from && this.pane(value.task_id);
    if (existing) {
      existing.adopt(value.view);
      this.announce(`Started ${name}`);
    } else if (from || (current && !origin?.floatNew)) {
      this.showInPane(index, value.task_id, false, value.view);
      this.announce(`Started ${name}`);
    } else this.setNote({ kind: "started", ids: [value.task_id], name });
    if (value.run_error) this.set({ error: "Couldn't start the task: " + value.run_error, errorOpensSettings: false });
    if (draft) this.finishSubmittedDraft(draft, current);
    else if (current && origin?.floatNew && !this.writingTask()) this.closeNewTask();
  }
  private finishSubmittedDraft(draft: SubmittedDraft, current: boolean): void {
    // A copy started after Send still belongs to the open draft.
    const sent = new Set(draft.newAttachments.map(a => a.id));
    const newAttachments = this.s.newAttachments.filter(a => !sent.has(a.id));
    const newRequest = this.s.newRequest === draft.newRequest ? "" : this.s.newRequest;
    const changed = this.s.project !== draft.project || this.s.base !== draft.base || !sameJSON(this.s.newChoice, draft.newChoice);
    if (changed || newRequest || newAttachments.length || this.s.importing.includes("new")) {
      this.set({ newRequest, newAttachments });
      return;
    }
    this.attachmentDraftID = crypto.randomUUID();
    this.set({ newRequest, newAttachments, choicesMade: false, base: "", ...(current ? { floatNew: false } : {}) });
    draft.done();
  }
  private readonly retryReads = new Map<number, Promise<WorkspaceRetryInfoData>>();
  private clearWorkspaceRetry(id: number): void {
    this.retryReads.delete(id);
    const workspaceRetries = new Map(this.s.workspaceRetries);
    if (workspaceRetries.delete(id)) this.set({ workspaceRetries });
  }
  async loadWorkspaceRetry(id: number): Promise<void> {
    if (this.retryReads.has(id)) return;
    this.clearWorkspaceRetry(id);
    const read = call(requests.workspaceRetryInfo(id));
    this.retryReads.set(id, read);
    const result = await read.then(value => value.retry ?? null, error => ({ error: message(error) }));
    if (this.retryReads.get(id) !== read) return;
    this.retryReads.delete(id);
    this.set({ workspaceRetries: new Map(this.s.workspaceRetries).set(id, result) });
  }
  // Only the button alongside the displayed path and commit can submit this token.
  retryWorkspace(id: number, token: string): void {
    const offer = this.s.workspaceRetries.get(id);
    if (!offer || !("token" in offer) || offer.token !== token || (this.s.creation && creationActive(this.s.creation))) return;
    const pending = this.s.creation?.retained_task_id === id ? this.creationDone : null;
    this.submit(requests.retryWorkspace(id, token), {
      settled: () => this.clearWorkspaceRetry(id),
      onFailure: () => void this.loadWorkspaceRetry(id),
    }, (value) => {
      this.set({ creation: null });
      this.creationDone = pending ?? {};
      this.applyCreation(value);
    });
  }

  // ---- Crews and roles --------------------------------------------------------

  // Pickers share a pending read. A saved edit supersedes it, even if its
  // reply arrives after the list returned by the edit.
  private crewRead: Promise<CrewsReply> | null = null;
  loadCrews(): void {
    if (!this.s.opened || this.s.closing || this.crewRead) return;
    const read = call(requests.crews());
    this.crewRead = read;
    if (this.s.crewLoadFailed) this.set({ crewLoadFailed: false });
    void read.then(
      value => { if (this.crewRead === read) this.replaceCrews(value); },
      () => {
        if (this.crewRead !== read) return;
        this.crewRead = null;
        if (!this.s.closing && !this.s.crews) this.set({ crewLoadFailed: true });
      },
    );
  }
  private refreshCrews(): void {
    this.crewRead = null;
    this.loadCrews();
  }
  private replaceCrews(crews: CrewsReply): void {
    this.crewRead = null;
    if (!this.s.closing) this.set({ crews, crewLoadFailed: false });
  }
  private readingRecords = false;
  loadRecords(): void {
    if (!this.s.opened || this.s.closing || this.readingRecords) return;
    this.readingRecords = true;
    void call(requests.recordBook()).then(value => {
      if (!this.s.closing) this.set({ records: value });
    }, () => {}).finally(() => { this.readingRecords = false; });
  }
  readonly crewDrafts = new CrewDrafts(() => this.saveCrewDraft());
  private saveCrewDraft(): void {
    if (this.s.busy || this.s.closing) return;
    const next = this.crewDrafts.next();
    if (!next) return;
    const [key, draft] = next;
    const edit = draft.edit;
    const formError = (error: string) => this.crewDrafts.finish(key, draft, error);
    if ("role" in edit) {
      this.updateRole(edit.role, edit.definition, formError, saved => this.crewDrafts.finish(key, draft, saved));
    } else {
      const custom = { ...edit.custom };
      if (!custom.instructions?.trim()) delete custom.instructions;
      if (!custom.added?.trim()) delete custom.added;
      this.setTeamRole(edit.team, edit.member, custom, formError, saved => this.crewDrafts.finish(key, draft, saved));
    }
  }

  // Crew screen edits. Each saved change rereads crews, roles and home rows.
  private crewEdited(): void {
    this.refreshCrews();
    this.refreshHome();
  }
  createRole(definition: RoleDefinition, into: readonly ExecutionSnapshot[], formError: ((m: string) => void) | undefined, done: (role: RoleRevision) => void): void {
    this.submit(requests.createRole(definition), { formError }, (role) => {
      this.addRole(role.reference, [...into]);
      done(role);
    });
  }
  private addRole(role: RoleRevision["reference"], teams: ExecutionSnapshot[]): void {
    const team = teams[0];
    if (!team) return this.crewEdited();
    const bindings = [...bindingsOf(team), { role, required: false }];
    this.submit(requests.updateRoleTeam(team.reference, bindings), {}, () => this.addRole(role, teams.slice(1)));
  }
  updateRole(role: RoleRevision, definition: RoleDefinition, formError?: (m: string) => void, done: (saved: RoleRevision) => void = () => {}): void {
    this.submit(requests.updateRole(role.reference, definition), { formError }, (saved) => {
      this.receiveRoles([saved]);
      this.crewEdited();
      done(saved);
    });
  }
  resetRole(role: RoleRevision, done: (saved: RoleRevision) => void): void {
    this.submit(requests.resetRole(role.reference), {}, (saved) => {
      this.receiveRoles([saved]);
      this.crewEdited();
      done(saved);
    });
  }
  deleteRole(role: RoleRevision): void {
    this.submit(requests.deleteRole(role.reference), {}, (value) => {
      this.replaceCrews(value);
      this.refreshHome();
    });
  }
  // The repository files a saved team's roles read; none when unreadable.
  teamRepoFiles(team: number): Promise<RepoFiles> {
    return call(requests.teamRepoFiles(team)).catch(() => null);
  }
  setTeamRole(team: ExecutionSnapshot, role: number, custom: RoleOverride, formError: (m: string) => void,
    done?: (saved: ExecutionSnapshot) => void): void {
    this.submit(requests.setTeamRole(team.reference, role, custom), { formError }, saved => {
      const current = this.s.crews;
      if (current) this.replaceCrews({ ...current, crews: current.crews.map(c =>
        c.kind === "team" && c.value.reference.id === saved.reference.id ? { ...c, value: saved } : c) });
      done?.(saved);
      this.crewEdited();
    });
  }
  // Saves a task's team as it runs, the models changed in the task included.
  // The first Save team says where team instructions go; later ones don't.
  firstTeamSave(): boolean {
    return !remembered(TEAM_SAVED);
  }
  saveTaskTeam(task: number, name: string): void {
    this.submit(requests.saveTaskTeam(task, name), {}, (home) => {
      remember(TEAM_SAVED, true);
      this.updateHome(home);
      this.refreshCrews();
      // Its panes read the task's team again, to say "Saved as".
      for (const pane of this.s.panes) if (pane.id === task) pane.refreshTeam();
    });
  }
  // Saves a copy of a team under another name.
  saveTeam(source: ExecutionReference, name: string): void {
    this.submit(requests.copyTeam(source, name), {}, (home) => {
      this.updateHome(home);
      this.refreshCrews();
    });
  }
  setCrewMembers(team: ExecutionSnapshot, bindings: readonly RoleBinding[]): void {
    this.submit(requests.updateRoleTeam(team.reference, bindings), {}, () => this.crewEdited());
  }
  createCrew(name: string, bindings: readonly RoleBinding[], done: (team: ExecutionSnapshot) => void = () => {}): void {
    this.submit(requests.createRoleTeam(name, bindings), {}, (team) => {
      this.crewEdited();
      done(team);
    });
  }
  // Any team can go, the last one too: Auto needs no saved team.
  deleteCrew(team: ExecutionSnapshot): void {
    this.submit(requests.deleteTeam(team.reference), {}, (value) => {
      this.replaceCrews(value);
      if (this.s.newChoice.kind === "team" && this.s.newChoice.id === team.reference.id) this.set({ newChoice: AUTO });
      this.refreshHome();
    });
  }
  private receiveRoles(roles: readonly RoleRevision[]): void {
    const current = this.s.crews;
    if (!current) return;
    this.set({
      crews: {
        ...current,
        crews: current.crews.map((crew) => {
          if (crew.kind !== "role") return crew;
          const saved = roles.find((role) => role.reference.id === crew.value.reference.id);
          return saved ? { kind: "role" as const, value: saved } : crew;
        }),
      },
    });
  }

  // ---- Detail, plan, trash ------------------------------------------------------

  private archiveRead?: symbol;
  private get viewingArchive(): boolean {
    return this.s.screen === "settings" && this.s.settingsSection === "archive" && !this.s.closing;
  }
  // Only this settings section uses these lists. Invalidate pending reads
  // on exit so a previous visit cannot overwrite a newer one.
  releaseArchive(): void {
    this.archiveRead = undefined;
    this.set({ archive: null, trash: null, archiveFailed: false, trashRead: null });
  }
  refreshArchive(removed: readonly number[] = []): void {
    if (!this.viewingArchive) return;
    const { archive } = this.s;
    if (archive && removed.length) {
      const tasks = archive.tasks.filter(task => !removed.includes(task.id));
      const archived_ms = { ...archive.archived_ms };
      for (const id of removed) delete archived_ms[id];
      this.set({ archive: { tasks, archived_ms } });
    }
    this.set({ archiveFailed: false });
    const read = this.archiveRead = Symbol();
    const current = () => this.archiveRead === read && this.viewingArchive;
    call(requests.archive()).then(
      archive => { if (current()) this.set({ archive }); },
      () => { if (current()) this.set({ archiveFailed: true }); },
    );
  }
  private readTrashPage(before: TrashCursor | undefined, apply: (page: TrashReply) => void, search = false): void {
    if (!this.viewingArchive) return;
    const read = { search };
    this.set({ trashRead: read });
    const current = () => this.s.trashRead === read && this.viewingArchive;
    const failed = () => {
      if (!current()) return;
      const retry = () => {
        if (this.s.trashRead?.retry === retry) this.readTrashPage(before, apply, search);
      };
      this.set({ trashRead: { search, retry } });
    };
    call(requests.trash(before)).then(page => {
      if (!current()) return;
      if (before && page.next_before && compareTrash(page.next_before, before) >= 0) return failed();
      apply(page);
    }, failed);
  }
  // Publish each page without advancing the browsing cursor.
  olderTrash(): void {
    const { trash } = this.s;
    if (this.s.trashRead || !trash?.next_before || trash.browseCount != null) return;
    this.searchTrashPage(trash.next_before);
  }
  private searchTrashPage(before: TrashCursor): void {
    this.readTrashPage(before, page => {
      const current = this.s.trash;
      if (!current) return;
      // Replace the range covered by this page. Keep unconfirmed older
      // matches visible until their page arrives, including during retry.
      const browseCount = current.browseCount ?? current.tasks.length;
      const next = page.next_before;
      const tasks = current.tasks;
      const start = olderIndex(tasks, before);
      const prefix = start === tasks.length ? tasks : tasks.slice(0, start);
      const tail = next && start < tasks.length ? tasks.slice(olderIndex(tasks, next)) : [];
      this.set({ trash: { ...current, browseCount, tasks: prefix.concat(page.tasks, tail) } });
      if (next) this.searchTrashPage(next);
      else this.set({ trashRead: null });
    }, true);
  }
  clearTrashResults(): void {
    const { trash, trashRead } = this.s;
    if (trashRead?.search) this.set({ trashRead: null });
    if (trash?.browseCount != null) {
      this.set({ trash: { ...trash, tasks: trash.tasks.slice(0, trash.browseCount), browseCount: undefined } });
    }
    if (trash?.next_before && !this.s.trash?.tasks.length && !this.s.trashRead) this.refreshTrash();
  }
  refreshTrash(before?: TrashCursor, first?: TrashReply): void {
    if (!this.viewingArchive) return;
    const previous = this.s.trash;
    // A paging click must not supersede a refresh or repeat a pending page.
    if (before && (this.s.trashRead || previous?.browseCount != null || !previous?.next_before
      || compareTrash(previous.next_before, before) !== 0)) return;
    // Refresh through the oldest row in view. Publish once so a refresh
    // never shrinks the list to page one while the user is browsing it.
    const count = previous?.browseCount ?? previous?.tasks.length ?? 0;
    const last = before === undefined ? previous?.tasks[count - 1] : undefined;
    const oldest = last && trashKey(last);
    const tasks = before === undefined ? [] : [...(previous?.tasks ?? [])];
    const append = (page: TrashReply) => {
      tasks.push(...page.tasks);
      const next = page.next_before;
      if (oldest !== undefined && next != null && compareTrash(next, oldest) > 0) {
        this.readTrashPage(next, append);
      } else {
        const current = this.s.trash;
        if (next && current?.browseCount != null) {
          const tail = current.tasks.slice(olderIndex(current.tasks, next));
          this.set({ trash: { ...page, tasks: tasks.concat(tail), browseCount: tasks.length } });
          this.searchTrashPage(next);
        } else {
          this.set({ trash: { ...page, tasks }, trashRead: null });
        }
      }
    };
    if (first) append(first);
    else this.readTrashPage(before, append);
  }
  renameTask(id: number, title: string, saved?: () => void): void {
    this.submit(requests.renameTask(id, title), {}, (home) => {
      this.updateHome(home);
      saved?.();
    });
  }
  // Keep Undo until the host confirms which operations succeeded.
  private retireUndo(kind: "archived" | "trashed", moved?: readonly number[]): void {
    const note = this.s.note;
    if (note?.kind !== kind) return;
    const ids = moved ? note.ids.filter(id => !moved.includes(id)) : [];
    if (ids.length === note.ids.length) return;
    const row = ids.length === 1 && this.s.archive?.tasks.find(task => task.id === ids[0]);
    const name = row ? rowTitle(row) : ids.length === 1 ? "1 task" : `${ids.length} tasks`;
    this.set({ note: ids.length ? { kind, ids, name } : null });
  }

  // The host commits each task separately. Even on partial failure, read
  // Home once and offer Undo only for tasks that actually moved.
  archiveTasks(ids: readonly number[], archived = true): boolean {
    if (!ids.length) return false;
    const first = this.taskRow(ids[0]!);
    const moved: number[] = [];
    const each = async () => {
      for (const id of ids) {
        await call(requests.archiveTask(id, archived));
        moved.push(id);
        if (archived) this.leaveTask(id);
      }
    };
    const settled = () => {
      if (!moved.length) return;
      if (!archived) {
        this.retireUndo("archived", moved);
        this.announce(moved.length === 1 ? "Unarchived 1 task" : `Unarchived ${moved.length} tasks`);
      }
      this.reloadPages = true;
      this.refreshHome();
      this.refreshArchive(archived ? [] : moved);
      if (archived && first) {
        const name = moved.length === 1 ? rowTitle(first) : `${moved.length} tasks`;
        this.setNote({ kind: "archived", ids: moved, name });
      }
    };
    return this.submit(each, { settled }, () => {});
  }
  // Archive and Trash stop the shell. Restoring a task must not start another
  // just because the previous pane had its terminal open.
  private leaveTask(id: number): void {
    this.shownTerminals.delete(id);
    this.dropPane(id);
  }
  trashTask(id: number): void {
    const row = this.taskRow(id) ?? this.s.archive?.tasks.find(task => task.id === id);
    this.submit(requests.trashTask(id), {}, (home) => {
      this.leaveTask(id);
      if (this.attachmentOwners.delete(id)) {
        this.set({ importing: this.s.importing.map(owner => owner === id ? null : owner) });
      }
      this.drafts.trash(id);
      this.updateHome(home);
      this.reloadOlderTasks();
      this.refreshTrash();
      this.refreshArchive([id]);
      if (row) this.setNote({ kind: "trashed", ids: [id], name: rowTitle(row) });
    });
  }
  // No ID empties Trash.
  deleteTrashed(id?: number): void {
    this.submit(requests.deleteTrashed(id), {}, (trash) => {
      this.retireUndo("trashed", id === undefined ? undefined : [id]);
      this.announce(id === undefined ? "Emptying Trash" : "Deleting task permanently");
      // The host has expired these rows even if fetching later pages fails.
      const previous = this.s.trash;
      if (previous) {
        const expire = (row: TrashReply["tasks"][number]) =>
          id === undefined || row.task.id === id ? { ...row, expires_ms: 0 } : row;
        this.set({ trash: { ...previous, tasks: previous.tasks.map(expire) } });
      }
      this.refreshTrash(undefined, trash);
    });
  }
  restoreTask(id: number): boolean {
    return this.submit(requests.restoreTask(id), {}, (home) => {
      this.retireUndo("trashed", [id]);
      this.announce("Restored task from Trash");
      this.updateHome(home);
      this.reloadOlderTasks();
      // Restoring a task keeps its archive flag. Home omits archived rows.
      if (!home.tasks.some(row => row.id === id)) this.refreshArchive();
      const trash = this.s.trash;
      if (!trash) return this.refreshTrash();
      // Restore removes exactly one row. The sort key still works even
      // when that row was the last on the page. Refreshes accumulate a
      // private copy, but search appends to the current, filtered rows.
      const index = trash.tasks.findIndex(row => row.task.id === id);
      const tasks = index < 0 ? trash.tasks : trash.tasks.filter((_, i) => i !== index);
      let { browseCount } = trash;
      if (browseCount != null && index >= 0 && index < browseCount) browseCount--;
      this.set({ trash: { ...trash, tasks, browseCount } });
      if (!this.s.trashRead?.search && (this.s.trashRead || (!tasks.length && browseCount == null && trash.next_before != null))) this.refreshTrash();
    });
  }

  // ---- Attachments ---------------------------------------------------------------

  // The host copies the file into app data, so the source can go away.
  // A work folder's files for @ mentions, read again once a list opens after
  // a short while so new files show up. Failures leave the list empty. Lists
  // past that while leave as a new one is read, so only recent folders' stay.
  private folderFiles = new Map<string, { at: number; list: Promise<WorkspaceFilesReply> }>();
  mentionFiles(folder: string, query = ""): Promise<WorkspaceFilesReply> {
    if (query) return call(requests.workspaceFiles(folder, query));
    const now = Date.now();
    const cached = this.folderFiles.get(folder);
    if (cached && now - cached.at < MENTION_FILES_FRESH) return cached.list;
    dropStale(this.folderFiles, now - MENTION_FILES_FRESH);
    const list = call(requests.workspaceFiles(folder));
    void list.catch(() => {
      if (this.folderFiles.get(folder)?.list === list) this.folderFiles.delete(folder);
    });
    this.folderFiles.set(folder, { at: now, list });
    return list;
  }
  private checkDraftAttachments(): void {
    const draft = this.attachmentDraftID;
    const saved = this.s.newAttachments;
    void this.trackAttachment("new", call(requests.draftAttachmentIDs(draft)).then((ids) => {
      if (this.attachmentDraftID !== draft) return;
      const missing = this.s.newAttachments.filter((item) => saved.includes(item) && !ids.includes(item.id));
      if (!missing.length) return;
      this.set({
        newAttachments: this.s.newAttachments.filter((item) => !missing.includes(item)),
        error: "Attach these files again before sending: " + missing.map((item) => item.name).join(", "),
        errorOpensSettings: false,
      });
    }));
  }
  // Count clipboard reads and file imports separately. A paste can start
  // several copies. Only the composer that owns them waits for the last one.
  // Moving a task to Trash invalidates pending imports, even if restored before
  // the clipboard or a file copy replies.
  private readonly attachmentOwners = new Map<number | "new", symbol>();
  async trackAttachment<T>(owner: number | "new", work: Promise<T>,
    finish?: (value: T, current: boolean) => unknown, recover?: () => boolean): Promise<void> {
    const token = this.attachmentOwners.get(owner) ?? Symbol();
    this.attachmentOwners.set(owner, token);
    const current = () => this.attachmentOwners.get(owner) === token;
    this.set({ importing: [...this.s.importing, owner] });
    try {
      const value = await work;
      await finish?.(value, current());
    } catch (error) {
      if (current() && !recover?.()) this.failed(error);
    } finally {
      const importing = [...this.s.importing];
      importing.splice(importing.indexOf(current() ? owner : null), 1);
      if (!importing.includes(owner)) this.attachmentOwners.delete(owner);
      this.set({ importing });
    }
  }
  // Clipboard, drag and browser notes all own temporary sources until the
  // copy finishes. A cancelled paste or a drop outside an editor has no owner.
  attach(paths: string | readonly string[], owner: number | "new" | null, temporary = false, recover?: () => boolean): void {
    const failures: string[] = [];
    const draftID = this.attachmentDraftID;
    for (const source of typeof paths === "string" ? [paths] : paths) {
      const cleanup = () => temporary ? native.discardPasted(source).catch(() => {
        // The shell also clears this launch's paste folder on exit.
      }) : undefined;
      if (owner === null || this.s.closing) {
        void cleanup();
        continue;
      }
      const copy = call(requests.importAttachment(source, owner === "new" ? { draftID } : { taskID: owner })).catch(error => {
        failures.push(`Couldn’t attach ${basename(source)}. ${message(error)}`);
        throw new NativeFailure(failures.join("\n"), error instanceof NativeFailure ? error.detail : {});
      }).finally(cleanup);
      void this.trackAttachment(owner, copy, (record, current) => {
        const item = { id: record.id, name: record.name, path: record.path };
        if (owner !== "new") {
          if (!current) return call(requests.discardTaskDraftAttachment(owner, item.id));
          const list = this.drafts.attach(owner, item);
          this.markDrafted(owner);
          this.pane(owner)?.attached(list);
        } else if (draftID === this.attachmentDraftID) {
          this.set({ newAttachments: [...this.s.newAttachments, item] });
        } else {
          return call(requests.discardDraftAttachment(item.id, draftID));
        }
      }, recover);
    }
  }
  removeNewAttachment(id: string): void {
    this.set({ newAttachments: this.s.newAttachments.filter((a) => a.id !== id) });
    void call(requests.discardDraftAttachment(id, this.attachmentDraftID)).catch(() => {});
  }
  dismissPush(id: number, job: number): void {
    this.set({ dismissedPush: { ...this.s.dismissedPush, [id]: job } });
  }
  pullRequestJob(id: number) {
    return this.s.home?.pull_request_jobs?.find(job => job.task_id === id);
  }
  // The pane showing a task.
  pane(id: number): TaskView | undefined {
    return this.s.panes.find((pane) => pane.id === id);
  }
  // Opens the in-app browser for a task: at a server's port on this Mac, or
  // with the task's own development server as its suggested address.
  // Answers the browser's label, or null when it did not open.
  async openBrowser(id: number, port?: number): Promise<string | null> {
    const row = this.taskRow(id);
    if (!row || this.isBare(row.id)) return null;
    const url = port === undefined ? undefined : `http://localhost:${port}`;
    try {
      return (await native.openBrowser(row.id, row.project, url)) ?? null;
    } catch (error) {
      this.failed(error);
      return null;
    }
  }
  // The popover belongs to the task that used the browser when it opened,
  // even if the user is looking at a different task in the same project.
  nameBrowserRecipient({ label, task }: ShellEvents["browser-note-target"]): void {
    const row = this.taskRow(task);
    if (row) void native.browserNoteTitle(label, task, rowTitle(row)).catch(error => this.failed(error));
  }
  // A note the user wrote in the browser: its text joins the task's draft and
  // its picture is attached, and the user sends it to the Lead as any message.
  browserNote(note: ShellEvents["browser-note"]): void {
    if (this.s.closing) return this.attach(note.paths, null, true);
    const task = note.task_id;
    const add = (draft: string) => (draft.trim() ? `${draft}\n\n${note.text}` : note.text);
    const pane = this.pane(task);
    if (pane) {
      pane.setDraft(add(pane.store.state.draft));
      this.focusPane(this.s.panes.indexOf(pane));
    } else {
      this.rememberDraft(task, add(this.drafts.text(task)));
      this.openTask(task);
    }
    if (!note.paths.length) this.failed(new Error("Your note was added to the draft without a screenshot."));
    this.attach(note.paths, task, true);
  }

  // ---- Quitting -----------------------------------------------------------------

  // Let an admitted change finish its response and any chained saves before
  // freezing admission; cancelling Quit must not lose their callbacks. Then
  // freeze admission before the authoritative read, so a new Run cannot be
  // queued behind an empty snapshot but ahead of shutdown.
  async checkShutdown(): Promise<ShutdownStatus> {
    for (;;) {
      for (const key of this.crewDrafts.store.state.drafts.keys()) this.crewDrafts.flush(key);
      if (!this.s.busy && !this.s.importing.length && !this.s.panes.some(pane => pane.store.state.busy)) break;
      await new Promise(done => setTimeout(done, 100));
    }
    this.set({ closing: true });
    this.refreshTimer.stop();
    try {
      return await call(requests.shutdownStatus());
    } catch (error) {
      this.set({ error: message(error), errorOpensSettings: false });
      this.cancelShutdownCheck();
      throw error;
    }
  }
  cancelShutdownCheck(): void {
    this.set({ closing: false });
    this.requestRefresh(Scope.all);
  }
  async shutdown(): Promise<boolean> {
    this.set({ closing: true });
    for (const pane of this.s.panes) pane.close();
    this.creationPoll.reset();
    this.refreshTimer.stop();
    try {
      await call(requests.shutdown());
      return true;
    } catch (error) {
      this.set({ error: message(error), errorOpensSettings: false });
      return false;
    }
  }
}

export type TaskActionName =
  | { kind: "run" } | { kind: "resume"; handBack?: boolean } | { kind: "cancel" } | { kind: "recover" } | { kind: "reconcileWorkspace" }
  | { kind: "respond"; accept: boolean }
  // A platform choice, echoed as the host gave it, with the user's words on a decline.
  | { kind: "respondNative"; response: JSONValue; instructions?: string; forTask?: boolean }
  | { kind: "stopRole"; attempt: number }
  | { kind: "respondElicitation"; decision: ElicitationDecision; content?: JSONValue | null }
  | { kind: "answerLimit"; choice: LimitChoice; sameCause?: boolean }
  | { kind: "approveTeam"; team: TeamApproval }
  | { kind: "continueOnModels"; models: readonly RoleModelChoice[] };


// A connection check still under way; only connected, failed and cancelled end it.
export function connectionRunning(connection: CLIConnectionProgress | null | undefined): boolean {
  return connection != null && !["connected", "failed", "cancelled"].includes(connection.stage);
}
export function connectionCheck(home: HomeReply | null, provider: string): CLIConnectionProgress | null {
  return home?.connection_checks?.find((check) => check.provider === provider) ?? null;
}
// The provider's sign-in, when it is about this account line: one for no
// saved account covers the provider's line before any account is saved.
export function signInFor(home: HomeReply | null, provider: string, client: ClientConfiguration | null): SignInProgress | null {
  const progress = home?.sign_in;
  if (!progress || progress.provider !== provider) return null;
  if (progress.adding) return client === null ? progress : null;
  return client === null || progress.account == null || progress.account === client.account ? progress : null;
}
// A saved account is signed in and passed its last check.
export function workingAccount(client: ClientConfiguration): boolean {
  return client.account != null && !client.connection_error;
}
// The provider's check, when it is about this account: one with no account
// yet, or for no account in particular, covers every line.
export function checkForAccount(check: CLIConnectionProgress | null, client: ClientConfiguration | null): CLIConnectionProgress | null {
  return check != null && (client === null || check.account == null || check.account === client.account) ? check : null;
}
// What is wrong with one saved account, or with the provider before any
// account is saved: the kind when the core knows it, and the words. A saved
// profile still awaiting login reads as signed out. The provider's failed
// check speaks for the account it checked; asking again hides it at once.
export interface ConnectionProblem { readonly failure: ConnectionFailure | null; readonly text: string }
export function connectionProblem(
  state: Pick<AppState, "home" | "connectionAsked">, provider: string, client: ClientConfiguration | null,
): ConnectionProblem | null {
  if (state.connectionAsked === provider) return null;
  const check = checkForAccount(connectionCheck(state.home, provider), client);
  if (connectionRunning(check)) return null;
  if (check?.stage === "failed") return { failure: check.failure ?? null, text: check.error ?? "" };
  if (client !== null && client.account == null) {
    return { failure: { kind: "signed_out", command: providers.info(provider)?.login_command }, text: "" };
  }
  return client?.connection_error ? { failure: client.connection_failure ?? null, text: client.connection_error } : null;
}
export function restoreFailed(status: WorkspaceRestoreStatus): boolean {
  return status.checkpoint.workspace_snapshot?.restore?.applied !== true;
}
export function restoreAction(status: WorkspaceRestoreStatus): string | null {
  const snapshot = status.checkpoint.workspace_snapshot;
  if (restoreFailed(status)) return snapshot?.commit == null ? "Try again" : "Undo";
  if (status.execution_started) return null;
  return snapshot?.phase === "restore" ? "Undo" : null;
}
// `alone`: one role works alone, so the rewind went to before one of its
// turns. Its later runs are not turns to count; their footers say what went.
export function restoreText(status: WorkspaceRestoreStatus, alone = false): string {
  const point = `before ${status.role}'s ${alone ? "turn" : "call"}`;
  const calls = alone || status.later_calls === 0 ? ""
    : ` · ${status.later_calls} later ${status.later_calls === 1 ? "call" : "calls"} also rewound`;
  if (restoreFailed(status)) return `Rewind ${point} unfinished`;
  if (status.checkpoint.workspace_snapshot?.phase === "undo") return `Rewind ${point} undone`;
  return `Files rewound ${point}${calls}`;
}
// The user's reason for a rewind, as the message the Lead, or the one role
// working alone, reads in the same input as Bremen's own notice of that rewind.
export function rewindReasonMessage(status: WorkspaceRestoreStatus, reason: string, alone = false): string {
  const attempt = status.checkpoint.workspace_snapshot?.restore?.attempt_id;
  const point = alone ? "one of your turns" : `${status.role}'s call ${attempt}`;
  return `Why I rewound the files to before ${point}:\n\n${reason.trim()}`;
}
// A window past its reset time has started over: until the next read, the
// figure saved before the reset would overstate it, so it reads as empty.
function restarted(usage: ProviderUsage, now: number): ProviderUsage {
  return {
    ...usage,
    windows: usage.windows.map((w) => (w.resets_ms != null && w.resets_ms <= now && w.used_percent != null
      ? { ...w, used_percent: 0, resets_ms: null } : w)),
  };
}
export function bindingsOf(team: ExecutionSnapshot): RoleBinding[] {
  return team.config.roles.flatMap((member) => (member.definition ? [{ role: member.definition, required: member.required }] : []));
}

// Removes the entries read before `since`.
export function dropStale(entries: Map<string, { at: number }>, since: number): void {
  for (const [key, entry] of entries) if (entry.at < since) entries.delete(key);
}

// A failed request's message, on the form that sent it or on the screen's
// error line, which offers System Settings when folder access is missing.
export function showFailure(error: unknown, show: (patch: { error: string; errorOpensSettings: boolean }) => void,
  formError?: (message: string) => void): NativeFailure {
  const failure = error instanceof NativeFailure ? error : new NativeFailure(message(error));
  if (formError) formError(failure.message);
  else show({ error: failure.message, errorOpensSettings: failure.detail.folderAccess !== undefined });
  return failure;
}

export function message(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}
