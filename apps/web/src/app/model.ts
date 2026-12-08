// The page's app state and its link to the core: what the screens show and
// when they read the core. The shell keeps only the window and macOS services.
// AppModel holds what spans the window: Home, New task, Settings, Teams, the
// panes and the focus. A task's draft, attachments and message receipts stay
// here by task ID, so a pane that shows the task again picks them up. A
// `core-changed` notice marks what to read again; a pane reads only when its
// own task changed, and one timer here and one in each pane batch the reads.
import { call, type MenuBarUsage, native, NativeFailure, type ShellEvents } from "../native/host";
import { requests, type LimitChoice, type NativeRequest, type RoleBinding, type RoleModelChoice, type TeamApproval } from "../native/requests";
import type { JSONValue } from "../native/schema";
import type {
  TaskRecap,
  AccountUse, ArchiveReply, ClientConfiguration, ConnectionFailure, ControlSnapshot, CoreChange, CreatedTaskReply,
  CLIConnectionProgress, CrewsReply, Effort, ElicitationDecision, ExecutionReference, ExecutionSnapshot, FolderHead, HomeReply, ModelCapability, ModelIdentity, ProjectInfoReply,
  ProviderConnectionInfo, ProviderUsage, RecordBook, RepoFiles, RoleDefinition, RoleIdentity, RoleOverride, RoleReference, RoleRevision, RoleSymbol, ShutdownStatus,
  SignInProgress, StartupFailure, StorageStatus, TaskCreation, TaskRow, TaskViewReply,
  TrashReply, UsageAccount, WorkspaceRestoreStatus, WorkspaceRetryInfoData, Who,
  NotificationPreferences,
} from "../native/types";
import { menuBarTasks, TaskAlerts, type Alert } from "./alerts";
import { SheetDraft, sheetKeys } from "./sheet";
import { basename, observedAt, usageFresh, usageOver } from "./format";
import { connectionProblemTitle, creationNews, newerCliReason, rowTitle } from "./text";
import type { WaitingModel } from "../ui/Chooser";
import type { WorkspaceEntry } from "./mention";
import { sameJSON, Store } from "./store";
import { TaskView } from "./taskView";
import { terminalChanged } from "./terminal";

export type Screen = "work" | "newTask" | "settings" | "teams";
// Settings' sections, in the order its list shows them.
export const SETTINGS_SECTIONS = ["general", "subscriptions", "notifications", "archive", "advanced"] as const;
export type SettingsSection = typeof SETTINGS_SECTIONS[number];

export interface QueuedMessage {
  readonly id: number;
  readonly text: string;
  // The role call it goes to directly; null is the Lead.
  readonly to: number | null;
  // The core decides; a message about to be delivered can refuse changes.
  readonly editable: boolean;
  // Waiting for the Lead to wake; it can be sent now instead.
  readonly held: boolean;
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
  readonly lead: ModelIdentity | null;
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
  readonly more: boolean;
  readonly loading: boolean;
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
  // Set while quitting; no new work is admitted.
  readonly closing: boolean;
  // A state-changing request is running; one runs at a time.
  readonly busy: boolean;
  // A failed open: its words, and what the core knows of the cause (damaged or newer data).
  readonly startupFailure: { readonly text: string; readonly detail: StartupFailure | null } | null;
  readonly error: string | null;
  // The error is about folder access, which System Settings grants.
  readonly errorOpensSettings: boolean;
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
  // The focused pane's task.
  readonly selected: number | null;
  readonly workspaceRetry: { task: number; info: NonNullable<WorkspaceRetryInfoData["retry"]> } | null;
  readonly retryingTask: number | null;
  readonly crews: CrewsReply | null;
  // Teams' record of what roles and teams have done; read when Teams opens.
  readonly records: RecordBook | null;
  // New task draft: the request, who works, the folder and the starting branch.
  readonly newRequest: string;
  readonly newChoice: Who;
  readonly project: string;
  // Empty means the repository's default branch, resolved when the task is created.
  readonly base: string;
  readonly projectInfo: ProjectInfoReply | null;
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
  // The one background creation the host allows; kept across navigation.
  readonly creation: TaskCreation | null;
  // One-line notes about how a task started, such as a failed fetch.
  readonly startNotices: Readonly<Record<number, string>>;
  readonly trash: TrashReply | null;
  readonly archive: ArchiveReply | null;
  // A saved record, in a modal card over the window.
  readonly detail: Detail | null;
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

// One scheduled read: needed, in flight, and when it may run again after a failure.
export class RefreshRead {
  needed = false;
  inFlight = false;
  readyAt = 0;
  private delay = 500;
  get ready(): boolean {
    return this.needed && !this.inFlight && this.readyAt <= performance.now();
  }
  begin(): void {
    this.needed = false;
    this.inFlight = true;
  }
  resetRetry(): void {
    this.delay = 500;
    this.readyAt = performance.now();
  }
  // The answer is not ready yet, which is no failure: the read runs again
  // after `wait`, and a later failure backs off from the start.
  again(wait: number): void {
    this.finish(true);
    this.needed = true;
    this.readyAt += wait;
  }
  finish(success: boolean): void {
    this.inFlight = false;
    if (success) {
      this.resetRetry();
    } else {
      this.needed = true;
      this.readyAt = performance.now() + this.delay;
      this.delay = Math.min(this.delay * 2, 30_000);
    }
  }
}

// One timer for a set of reads: it fires at the earliest time a read is due,
// and never sooner than 100 ms from now, so bursts of change notices share one
// pass. Earlier schedules win; a later one leaves the timer as it is.
export class RefreshTimer {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private deadline: number | null = null;
  schedule(deadlines: readonly number[], run: () => void): void {
    if (deadlines.length === 0) return;
    const deadline = Math.max(Math.min(...deadlines), performance.now() + 100);
    if (this.deadline !== null && this.deadline <= deadline) return;
    this.stop();
    this.deadline = deadline;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.deadline = null;
      run();
    }, deadline - performance.now());
  }
  // Every read that is wanted and not on its way.
  static due(reads: readonly RefreshRead[]): number[] {
    return reads.filter((r) => r.needed && !r.inFlight).map((r) => r.readyAt);
  }
  stop(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.deadline = null;
  }
}

const usageKey = (provider: string, account: string) => `${provider}/${account}`;

// Metadata from the latest host response, shared by model menus and usage marks.
export const providers = {
  connections: [] as readonly ProviderConnectionInfo[],
  info(id: string): ProviderConnectionInfo | undefined {
    return this.connections.find((c) => c.provider === id || c.usage_provider === id);
  },
  usage(id: string): string {
    return this.info(id)?.usage_provider ?? id;
  },
  name(id: string): string {
    return this.info(id)?.display_name ?? id;
  },
  order(id: string): number {
    return this.info(id)?.model_menu_order ?? Number.MAX_SAFE_INTEGER;
  },
};

// The most tasks one task_recaps request reads; the host refuses more.
const RECAPS_AT_ONCE = 20;
// Product decision: a folder's file list is read again after ten seconds.
const MENTION_FILES_FRESH = 10_000;
// Product decision: past 70% of a window the usage dots turn amber.
const USAGE_WARN_FROM = 70;

// Prompts answered in a form card: MCP elicitations and Codex and Claude
// user-input questions.
export function answersInCard(kind: string): boolean {
  return kind === "mcp_elicitation" || kind === "codex_user_input" || kind === "claude_user_input";
}

export class AppModel {
  // `announce` reads text to VoiceOver, interrupting it when urgent; the page
  // passes it, as the model draws nothing.
  constructor(private readonly announce: (text: string, urgent?: boolean) => void = () => {}) {}
  readonly store = new Store<AppState>({
    home: null, older: { rows: [], cursor: null, pages: 0, more: false, loading: false },
    storage: null, opened: false, closing: false, busy: false, startupFailure: null, error: null,
    errorOpensSettings: false, screen: "work", firstRun: null, sidebarHidden: remembered(SIDEBAR_HIDDEN), settingsSection: "general", teamsOpen: null, floatNew: false, newTaskAsked: 0, note: null, drafted: [], panes: [], focus: 0, selected: null,
    workspaceRetry: null, retryingTask: null, crews: null, records: null, newRequest: "", newChoice: AUTO, project: "", base: "",
    projectInfo: null, newAttachments: [], creation: null, startNotices: {}, trash: null, archive: null, detail: null,
    usageAsked: [], connectionAsked: null, visible: true, active: true,
  });
  private get s(): AppState {
    return this.store.state;
  }
  private set(patch: Partial<AppState>): void {
    const before = this.s;
    this.store.set(patch);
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
  }
  private notificationsSeen(home: HomeReply): void {
    const prefs = home.notifications;
    // Ask for permission once there is work to hear about, not on an empty first run.
    const ask = home.notification_tasks.length > 0
      && [prefs.response_needed, prefs.completed, prefs.failed].some((delivery) => delivery !== "off");
    void native.notificationsSeen(this.s.active ? this.showing() : [], ask);
  }
  // The tasks the window shows.
  showing(state = this.s): number[] {
    return state.visible && state.screen === "work" ? state.panes.map((pane) => pane.id) : [];
  }
  // The pane the sidebar, shortcuts and links act on.
  focused(state = this.s): TaskView | null {
    return state.panes[state.focus] ?? null;
  }

  private homeRefresh = new RefreshRead();
  private storageRefresh = new RefreshRead();
  private refreshTimer = new RefreshTimer();
  private reattachRequested = false;
  private drafts = new Map<number, string>();
  private attachmentDrafts = new Map<number, TaskAttachment[]>();
  private messageReceipts = new Map<number, { text: string; reply: number | null; to: number | null; id: string }>();
  // Tasks whose terminal the user showed in this run. A pane that moves to
  // another task keeps its terminal hidden there, so no shell starts unasked.
  private shownTerminals = new Set<number>();
  // Set once the user picks a folder or No folder, or who runs the task. Until
  // then Home's last choice is used, and each choice is kept apart from the other.
  private projectChosen = false;
  // The error a failed folder read left, so a Home that finds the folder
  // gone can take it back: the folder chip says so instead.
  private projectReadFailed: { path: string; error: string | null } | null = null;
  private whoChosen = false;
  // Who the user picked in each folder this session, before any task starts there.
  private readonly pickedWho = new Map<string, Who>();
  // stay: the task was asked for from the floating composer, so the task on screen stays.
  private creationDone: { request: string | null; done: () => void; stay: boolean } | null = null;
  private creationPolling = false;
  private creationRetry: ReturnType<typeof setTimeout> | null = null;
  private creationRetryDelay = 1000;
  private creationReadyAt = 0;
  private pendingNotificationTask: number | null = null;
  private usageRequested = new Map<string, number>();
  private alerts = new TaskAlerts((provider) => providers.name(provider));
  attachmentDraftID = crypto.randomUUID();
  // What the user chose and wrote on each task's sheet, while its request stands.
  private sheetDrafts = new Map<number, Map<string, SheetDraft>>();
  // The rewind whose reason the user sent, by task and restore checkpoint, so
  // opening the task again does not offer a second reason.
  private explainedRewinds = new Map<number, number>();

  // ---- Derived values ------------------------------------------------------

  // Tasks, newest page first, then any older pages the user loaded. A task
  // still being created cannot be opened or trashed yet.
  taskRows(state = this.s): TaskRow[] {
    const reserved = state.creation && creationActive(state.creation) ? state.creation.progress?.task_id : null;
    const first = state.home?.tasks ?? [];
    const shown = new Set(first.map((row) => row.id));
    return [...first, ...state.older.rows.filter((row) => !shown.has(row.id))].filter((row) => row.id !== reserved);
  }
  // One listed task, found without building the whole list.
  taskRow(id: number | null, state = this.s): TaskRow | undefined {
    if (id === null) return undefined;
    return state.home?.tasks.find((row) => row.id === id) ?? state.older.rows.find((row) => row.id === id);
  }
  explainedRewind(task: number): number | null {
    return this.explainedRewinds.get(task) ?? null;
  }
  rewindExplained(task: number, checkpoint: number): void {
    this.explainedRewinds.set(task, checkpoint);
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
  // A full page may have more behind it; Home pages hold 50 tasks.
  static readonly homePage = 50;
  hasOlderTasks(state = this.s): boolean {
    if (!state.home) return false;
    return state.older.pages === 0 ? state.home.tasks.length >= AppModel.homePage : state.older.more;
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
  projectName(path: string): string {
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
  whoChoice(state = this.s): Who {
    const who = state.newChoice;
    if (state.crews === null) return who;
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
    return (state.home?.usage ?? [])
      .filter((usage) => catalog.some((row) => {
        const model = (row as { model?: { provider?: string; account?: string } } | null)?.model;
        return model?.provider === usage.provider && model.account === usage.account;
      }))
      .map((usage) => restarted(usage, now));
  }
  refreshingUsage(state = this.s): Set<string> {
    return new Set([
      ...(state.home?.usage_refreshing ?? []).map((a) => usageKey(a.provider, a.account)), ...state.usageAsked,
    ]);
  }
  private usageAccounts(): UsageAccount[] {
    const seen = new Map<string, UsageAccount>();
    for (const client of this.s.home?.clients ?? []) {
      if (!client.account) continue;
      const account = { provider: providers.usage(client.provider), account: client.account };
      seen.set(usageKey(account.provider, account.account), account);
    }
    return [...seen.values()];
  }
  private scheduledUsage(): ProviderUsage[] {
    const accounts = new Set(this.usageAccounts().map((a) => usageKey(a.provider, a.account)));
    return (this.s.home?.usage ?? []).filter((usage) => accounts.has(usageKey(usage.provider, usage.account)));
  }
  private usageDue(key: string, observed: number | null, now: number): number {
    const last = Math.max(observed ?? -Infinity, this.usageRequested.get(key) ?? -Infinity);
    return Math.max(now, last + usageFresh);
  }
  private nextUsageRead(): number | null {
    if (!this.s.visible || !this.s.active) return null;
    const now = Date.now();
    const refreshing = this.refreshingUsage();
    const dues = this.usageAccounts()
      .filter((a) => !refreshing.has(usageKey(a.provider, a.account)))
      .map((a) => this.usageDue(usageKey(a.provider, a.account), observedAt(this.savedUsage(a)), now));
    if (dues.length === 0) return null;
    return performance.now() + (Math.min(...dues) - now);
  }
  private savedUsage(account: UsageAccount): ProviderUsage | undefined {
    return this.s.home?.usage.find((u) => u.provider === account.provider && u.account === account.account);
  }
  // The shared rule for every usage screen: read again what is older than the
  // fresh age, or everything shown when the user asks. Reads run in the
  // background and never mark the model busy.
  refreshUsage(usages: readonly ProviderUsage[], force = false): void {
    if (!this.s.opened || this.s.closing) return;
    const now = Date.now();
    const read = new Set((this.s.home?.usage ?? []).map((u) => usageKey(u.provider, u.account)));
    const keys = new Map<string, UsageAccount>();
    for (const usage of usages) keys.set(usageKey(usage.provider, usage.account), usage);
    for (const account of this.usageAccounts()) {
      const key = usageKey(account.provider, account.account);
      if (!read.has(key) && !keys.has(key)) keys.set(key, account);
    }
    const refreshing = this.refreshingUsage();
    for (const [key, account] of keys) {
      if (refreshing.has(key)) continue;
      const observed = observedAt(usages.find((u) => usageKey(u.provider, u.account) === key));
      if (!force && this.usageDue(key, observed, now) > now) continue;
      this.usageRequested.set(key, now);
      this.set({ usageAsked: [...this.s.usageAsked, key] });
      call(requests.refreshUsage(account.provider, account.account))
        .then((home) => { if (!this.s.closing) this.updateHome(home); })
        .catch(() => {})
        .finally(() => {
          this.set({ usageAsked: this.s.usageAsked.filter((k) => k !== key) });
          this.scheduleRefresh();
        });
    }
  }
  usageReadHelp(usage: ProviderUsage): string {
    return this.s.home?.usage_failures?.find((f) => f.provider === usage.provider && f.account === usage.account)?.reason ?? "";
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
  sharedWindows(usage: ProviderUsage): ProviderUsage["windows"][number][] {
    return usage.windows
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
  usageTone(reading: ProviderUsage, windows: readonly ProviderUsage["windows"][number][]): "over" | "warn" | "" {
    if (windows.some((w) => usageOver(w.used_percent ?? null, this.cap(reading.provider, reading.account, w.window)))) return "over";
    return windows.some((w) => (w.used_percent ?? 0) > USAGE_WARN_FROM) ? "warn" : "";
  }
  // The menu bar's usage items: each platform's shared windows as the
  // sidebar's domino shows them, with their figures.
  private menuBarUsage(home: HomeReply): MenuBarUsage[] {
    return this.platformUsage(home.usage).flatMap((reading) => {
      const windows = this.sharedWindows(reading).slice(0, 2);
      if (windows.length === 0) return [];
      return [{
        name: providers.name(reading.provider), tone: this.usageTone(reading, windows),
        windows: windows.map((w) => Math.min(100, Math.max(0, w.used_percent ?? 0))),
      }];
    });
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

  async open(): Promise<void> {
    if (this.s.busy || this.s.opened || this.s.closing) return;
    // Busy from the start, so a second open while the shell answers sends nothing.
    this.set({ error: null, busy: true });
    const boot = await native.bootstrap();
    if (!boot) {
      this.set({ busy: false, startupFailure: { text: "The app host isn't available", detail: null } });
      return;
    }
    try {
      const home = await call(requests.open(boot.dataDirectory));
      this.finishedRequest();
      this.set({ opened: true, startupFailure: null });
      this.updateHome(home);
      if (home.clients.length === 0) this.set({ firstRun: "subscriptions", screen: "settings", settingsSection: "subscriptions", floatNew: false });
      this.refreshUsage(this.scheduledUsage(), true);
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
      await this.open();
      return moved_to;
    } catch (error) {
      this.set({ busy: false, startupFailure: { text: message(error), detail: null } });
      return null;
    }
  }


  // The window was shown or hidden, or the app changed activity.
  visibility(visible: boolean, active: boolean): void {
    const was = this.s.visible;
    this.set({ visible, active });
    if (visible && !was) this.shown();
    else if (!visible && was) this.detached();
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
    for (const pane of this.s.panes) pane.detach();
    void call(requests.detach()).catch(() => {});
  }
  private finishedRequest(): void {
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
    if (change.scopes & Scope.terminal) terminalChanged();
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
      this.pollCreation();
      for (const pane of this.s.panes) if (tasks === null || tasks.includes(pane.id)) pane.requestRefresh();
    }
    this.scheduleRefresh();
  }
  private scheduleRefresh(): void {
    const s = this.s;
    if (!s.opened || s.closing || s.busy) return;
    const deadlines = RefreshTimer.due([this.homeRefresh, this.storageRefresh]);
    const usage = this.nextUsageRead();
    if (usage !== null) deadlines.push(usage);
    // At most one outstanding read of each scope. Failed reads back off
    // independently; a missing task view cannot freeze the app summary.
    this.refreshTimer.schedule(deadlines, () => {
      const s = this.s;
      if (!s.opened || s.closing || s.busy) return;
      if (s.visible && s.active) this.refreshUsage(this.scheduledUsage());
      if (this.homeRefresh.ready) this.readHome();
      if (this.storageRefresh.ready) this.readStorage();
      this.scheduleRefresh();
    });
  }
  private readStorage(): void {
    this.storageRefresh.begin();
    call(requests.storage()).then(
      (value) => {
        this.storageRefresh.finish(true);
        if (this.s.closing) return;
        this.set({ storage: value });
        // A pass may have removed tasks that were waiting to be deleted.
        if (this.s.trash?.tasks.some((row) => trashRemoving(row))) this.refreshTrash();
      },
      () => this.storageRefresh.finish(false),
    ).finally(() => this.scheduleRefresh());
  }
  private updateHome(home: HomeReply): void {
    providers.connections = home.connections ?? [];
    this.set({ home, storage: home.storage });
    this.signInIfSignedOut(home);
    const who = home.new_task_defaults?.who;
    if (!this.whoChosen && who) this.set({ newChoice: who });
    if (!this.projectChosen) {
      // Read the folder again only when it changes. Every Home refresh would
      // otherwise take the Git lock while a role's snapshot may hold it.
      const project = home.new_task_defaults?.project ?? this.s.project;
      if (project !== this.s.project || (project !== "" && this.s.projectInfo === null)) this.selectProject(project, false);
    }
    const failed = this.projectReadFailed;
    if (failed && failed.path === this.s.project && this.folderMissing(failed.path) && this.s.error === failed.error) {
      this.projectReadFailed = null;
      this.dismissError();
    }
    for (const pane of this.s.panes) pane.homeChanged();
    // The Dock badge and the menu bar item count tasks waiting for the user;
    // running work keeps the Mac awake and shows in the menu bar item.
    void native.setStatus(home.response_needed, (home.active_tasks ?? 0) > 0, menuBarTasks(home, Date.now()), this.menuBarUsage(home));
    this.notify(home);
  }
  // A task that starts waiting, finishes or fails posts a notification; one
  // on screen is read out instead. The body waits for the task's records when
  // they can say more, and keeps its plain line when they cannot be read.
  private notify(home: HomeReply): void {
    this.notificationsSeen(home);
    const alerts = this.alerts.update(home.notification_tasks, home.notifications, this.showing(), this.s.active);
    const statuses = new Map(home.notification_tasks.map((row) => [row.id, row.status]));
    const reads = (alert: Alert) => {
      const status = statuses.get(alert.task);
      return status && TaskAlerts.readsRecords(status) ? status : null;
    };
    const post = (recaps: ReadonlyMap<number, TaskRecap>) => {
      for (const alert of alerts) {
        const status = reads(alert);
        const recap = recaps.get(alert.task);
        const body = status && recap ? TaskAlerts.recorded(status, recap) ?? alert.body : alert.body;
        if (alert.shown) this.announce(`${alert.title}: ${body}`);
        else void native.notify(alert.task, alert.title, body, alert.sound);
      }
    };
    const ids = alerts.filter((alert) => reads(alert) !== null).map((alert) => alert.task).slice(0, RECAPS_AT_ONCE);
    if (ids.length === 0) post(new Map());
    else call(requests.taskRecaps(ids)).then((list) => post(new Map(list.map((recap) => [recap.task_id, recap]))), () => post(new Map()));
  }
  refreshHome(): void {
    if (!this.s.opened || this.s.closing) return;
    this.homeRefresh.needed = true;
    if (!this.homeRefresh.inFlight) this.readHome();
  }
  private readHome(): void {
    this.homeRefresh.begin();
    call(requests.home()).then(
      (home) => {
        this.homeRefresh.finish(true);
        if (!this.s.closing) this.updateHome(home);
      },
      (error) => {
        this.homeRefresh.finish(false);
        if (!this.s.closing) this.failed(error);
      },
    ).finally(() => this.scheduleRefresh());
  }
  loadOlderTasks(): void {
    if (this.s.older.loading) return;
    this.readOlderPage(() => {});
  }
  // Trash and restore change which tasks the loaded pages hold; read them again.
  private reloadOlderTasks(): void {
    const pages = this.s.older.pages;
    if (pages === 0) return;
    this.set({ older: { rows: [], cursor: null, pages: 0, more: false, loading: false } });
    const next = (left: number) => { if (left > 0) this.readOlderPage(() => next(left - 1)); };
    next(pages);
  }
  private readOlderPage(done: () => void): void {
    const { older, home } = this.s;
    const cursor = older.pages === 0 ? home?.next_before : older.cursor;
    if (!this.s.opened || this.s.closing || !(older.pages === 0 || older.more) || cursor == null) return;
    this.set({ older: { ...older, loading: true } });
    call(requests.home(cursor)).then(
      (page) => {
        const o = this.s.older;
        this.set({
          older: {
            rows: [...o.rows, ...page.tasks], cursor: page.next_before, pages: o.pages + 1,
            more: page.tasks.length >= AppModel.homePage, loading: false,
          },
        });
        done();
      },
      (error) => {
        this.set({ older: { ...this.s.older, loading: false } });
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
  // New task from anywhere, by button or ⌘N: no request and the default branch,
  // with the last team, in the given folder ("" for none) or else the last one.
  // Over a task the composer floats in that task's folder and the task stays;
  // anywhere else the New task screen opens. Asked again while a new task is
  // being written, it keeps the draft and puts the cursor back in its box.
  startNewTask(project?: string): void {
    if (this.s.closing) return;
    if (this.newTaskOpen()) {
      if (project !== undefined && project !== this.s.project) this.selectProject(project);
      this.set({ newTaskAsked: this.s.newTaskAsked + 1 });
      return;
    }
    for (const item of this.s.newAttachments) this.removeNewAttachment(item.id);
    this.attachmentDraftID = crypto.randomUUID();
    const over = this.s.screen === "work" && this.s.selected !== null;
    this.set({ newRequest: "", base: "", ...(over ? { floatNew: true } : { screen: "newTask" as const }) });
    const folder = project ?? (over ? this.taskRow(this.s.selected)?.project : undefined);
    if (folder !== undefined && folder !== this.s.project) this.selectProject(folder);
  }
  // A new task is being written: its screen, the empty window's, or the floating composer.
  newTaskOpen(state = this.s): boolean {
    return state.screen === "newTask" || (state.screen === "work" && state.selected === null) || this.newTaskFloats(state);
  }
  // The floating composer shows only over a task; leaving the task screen hides it.
  newTaskFloats(state = this.s): boolean {
    return state.floatNew && state.screen === "work" && state.selected !== null;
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
    this.whoChosen = true;
    this.pickedWho.set(this.s.project, choice);
    this.set({ newChoice: choice });
  }
  setBase(base: string): void {
    this.set({ base });
  }

  // Read the project's branches; a new project starts from its default branch.
  selectProject(path: string, chosen = true): void {
    if (chosen) this.projectChosen = true;
    // Product decision: moving to a folder brings back who the user picked
    // there this session, else who worked on its last task; a folder with
    // neither keeps the current choice.
    const remembered = this.s.project === path ? null
      : this.pickedWho.get(path) ?? (path === "" ? null : this.s.home?.project_preferences[path]?.who ?? null);
    this.set({ project: path, projectInfo: null, ...(this.s.project !== path ? { base: "" } : {}), ...(remembered ? { newChoice: remembered } : {}) });
    // A folder that is gone has nothing to read; the folder chip says so.
    if (!this.s.opened || this.s.closing || path === "" || this.folderMissing(path)) return;
    call(requests.projectInfo(path)).then(
      (info) => {
        if (this.s.project !== path) return;
        if (this.s.errorOpensSettings) this.set({ error: null, errorOpensSettings: false });
        this.set({ projectInfo: info });
        if (info.git && !info.git.branches.some((b) => b.reference === this.s.base)) this.set({ base: "" });
      },
      (error) => {
        if (this.s.project !== path) return;
        this.failed(error);
        this.projectReadFailed = { path, error: this.s.error };
        // Ask again once the user has answered macOS.
        if (error instanceof NativeFailure && error.detail.folderAccess === "pending") {
          setTimeout(() => { if (this.s.project === path && !this.s.projectInfo) this.selectProject(path); }, 2000);
        }
      },
    );
  }
  // Commit a plain folder once, then use it like any repository.
  setUpGit(path: string): void {
    if (this.s.project !== path || this.s.busy) return;
    this.set({ busy: true });
    call(requests.setUpGit(path)).then(
      (info) => { if (this.s.project === path) this.set({ projectInfo: info, base: "" }); },
      (error) => this.failed(error),
    ).finally(() => this.set({ busy: false }));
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
      this.updateHome(home);
      if (this.s.project === project) this.selectProject(to, false);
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
    const prepared = this.taskRows().find((row) => row.id === id)?.prepared ?? true;
    this.openTask(id, !prepared);
    return true;
  }
  // Opens a task from the sidebar, a shortcut or a link. A pane already
  // showing it takes the focus; otherwise the focused pane shows it. Opening
  // the focused pane's task again starts it fresh at the Lead conversation.
  openTask(id: number, prepare = false): void {
    if (this.s.busy || this.s.closing) return;
    const shown = this.s.panes.findIndex((pane) => pane.id === id);
    if (shown !== -1 && shown !== this.s.focus && this.s.screen === "work") return this.focusPane(shown);
    this.showInPane(shown !== -1 ? shown : this.s.focus, id, prepare);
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
    this.set({ focus: index, selected: this.s.panes[index]!.id, screen: "work" });
  }
  // The other pane takes the window.
  closePane(index: number): void {
    const pane = this.s.panes[index];
    if (!pane || this.s.panes.length < 2) return;
    void call(requests.closeView(pane.id)).catch(() => {});
    this.dropPane(pane.id);
  }
  private setPanes(panes: readonly TaskView[], focus: number): void {
    const split = panes.length > 1;
    if (split !== this.s.panes.length > 1) void native.setSplit(split);
    // With no task left, the floating composer has nothing to float over.
    this.set({ panes, focus, selected: panes[focus]?.id ?? null, screen: "work", floatNew: this.s.floatNew && panes.length > 0 });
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
    this.setPanes(panes, index);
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
  applyStorage(storage: StorageStatus): void {
    if (!sameJSON(storage, this.s.storage)) this.set({ storage });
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
  savedDraft(id: number): string {
    return this.drafts.get(id) ?? "";
  }
  savedAttachments(id: number): TaskAttachment[] {
    return this.attachmentDrafts.get(id) ?? [];
  }
  rememberDraft(id: number, draft: string): void {
    this.drafts.set(id, draft);
    this.markDrafted(id);
  }
  // A sent message leaves the draft, and its attachments with it.
  clearDraft(id: number, sent: string, attachments: boolean): void {
    if (this.drafts.get(id) === sent) this.drafts.set(id, "");
    if (attachments) this.attachmentDrafts.delete(id);
    this.markDrafted(id);
  }
  private markDrafted(id: number): void {
    const has = (this.drafts.get(id) ?? "").trim() !== "";
    if (has === this.s.drafted.includes(id)) return;
    this.set({ drafted: has ? [...this.s.drafted, id] : this.s.drafted.filter((task) => task !== id) });
  }
  // A failed response may follow a committed answer. Keep its original
  // question and identity even after a refresh shows the next workflow state.
  messageReceipt(id: number, text: string, reply: number | null, to: number | null = null): { text: string; reply: number | null; to: number | null; id: string } {
    const saved = this.messageReceipts.get(id);
    if (saved?.text !== text || saved.to !== to) {
      this.messageReceipts.set(id, { text, reply, to, id: crypto.randomUUID().toUpperCase() });
    }
    return this.messageReceipts.get(id)!;
  }
  messageDelivered(id: number): void {
    this.messageReceipts.delete(id);
  }

  // ---- Actions -------------------------------------------------------------

  // Runs a state-changing request, or a chain of them; one runs at a time, and
  // quitting waits for it. Returns whether it started; settled runs once it
  // ends either way.
  private submit<Reply>(
    request: NativeRequest<Reply> | (() => Promise<Reply>), options: { formError?: (m: string) => void; settled?: () => void },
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
        if (!this.s.closing) this.failed(error, options.formError);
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
    this.submit(requests.cancelCliDownload(provider), {}, (home) => this.updateHome(home));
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
    if (this.submit(requests.beginConnection({ provider, account, executable, maxPercent: 100 }), { settled }, (home) => this.updateHome(home))) {
      this.set({ connectionAsked: provider });
    }
  }
  // Connect: check the CLI, and when it turns out signed out, run its
  // sign-in in the browser (E84, E85); the check runs again once it ends.
  connect(provider: string, account?: string): void {
    this.signInWhenSignedOut.add(provider);
    this.beginConnection(provider, account);
  }
  private readonly signInWhenSignedOut = new Set<string>();
  private signInIfSignedOut(home: HomeReply): void {
    for (const provider of this.signInWhenSignedOut) {
      const check = connectionCheck(home, provider);
      if (connectionRunning(check)) continue;
      this.signInWhenSignedOut.delete(provider);
      if (check?.stage === "failed" && check.failure?.kind === "signed_out") this.signIn(provider, check.account ?? undefined);
    }
  }
  // The CLI's own sign-in; asked again while it waits, the CLI opens the browser again.
  signIn(provider: string, account?: string): void {
    this.submit(requests.signIn(provider, account), {}, (home) => this.updateHome(home));
  }
  // Task copies (E77): measuring runs in the background and storage reports it.
  measureTaskCopies(): void {
    void call(requests.measureTaskCopies()).then((home) => { if (!this.s.closing) this.updateHome(home); }, () => {});
  }
  cleanUpTaskCopies(tasks: readonly number[]): void {
    this.submit(requests.cleanUpTaskCopies(tasks), {}, (reply) => this.updateHome(reply.home));
  }
  // The diagnostics text goes to the clipboard; a failure shows as any other.
  async copyDiagnostics(): Promise<boolean> {
    try {
      const { text } = await call(requests.diagnostics());
      await native.copy(text);
      return true;
    } catch (error) {
      this.failed(error);
      return false;
    }
  }
  addAccount(provider: string): void {
    this.submit(requests.addAccount(provider), {}, (home) => this.updateHome(home));
  }
  setDefaultAccount(usageProvider: string, account: string): void {
    this.submit(requests.setDefaultAccount(usageProvider, account), {}, (home) => this.updateHome(home));
  }
  cancelSignIn(provider: string): void {
    this.submit(requests.cancelSignIn(provider), {}, (home) => this.updateHome(home));
  }
  // A queued check stops at once; a running one when the CLI's current read returns.
  cancelConnection(provider: string): void {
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
      if (reply.removed) this.loadCrews();
      else preview(reply.uses);
    });
  }

  // ---- Task creation -----------------------------------------------------------

  // A saved crew or Auto. The host prepares the workspace in the background.
  createTask(done: () => void): void {
    if (this.s.creation && creationActive(this.s.creation)) return;
    const { newRequest: request, project, base, newAttachments, floatNew: stay } = this.s;
    this.submit(requests.newTask({
      project: project === "" ? undefined : project, base: project === "" ? "" : base, who: this.whoChoice(),
      request, attachments: newAttachments.map((a) => a.id),
    }), {}, (value) => {
      this.set({ creation: null });
      this.creationDone = { request, done, stay };
      this.applyCreation(value);
    });
  }
  cancelCreation(): void {
    const creation = this.s.creation;
    if (!creation || !creationActive(creation) || creation.state === "stopping") return;
    this.submit(requests.cancelTaskCreation(creation.operation_id), {}, (value) => this.applyCreation(value));
  }
  // A failed creation stays on screen until the user closes it.
  dismissCreation(): void {
    if (this.s.creation && !creationActive(this.s.creation)) this.set({ creation: null });
  }
  private pollCreation(): void {
    const creation = this.s.creation;
    if (!creation || !creationActive(creation) || this.creationPolling || !this.s.opened || this.s.closing) return;
    if (this.creationReadyAt > performance.now()) {
      if (this.creationRetry === null) this.scheduleCreationPoll(this.creationReadyAt);
      return;
    }
    this.creationPolling = true;
    if (this.creationRetry !== null) clearTimeout(this.creationRetry);
    this.creationRetry = null;
    call(requests.pollTaskCreation(creation.operation_id)).then(
      (value) => {
        this.creationPolling = false;
        this.creationRetryDelay = 1000;
        this.applyCreation(value);
      },
      (error) => {
        this.creationPolling = false;
        this.failed(error);
        this.creationReadyAt = performance.now() + this.creationRetryDelay;
        this.scheduleCreationPoll();
        this.creationRetryDelay = Math.min(this.creationRetryDelay * 2, 30_000);
      },
    );
  }
  private scheduleCreationPoll(at?: number): void {
    if (this.creationRetry !== null) clearTimeout(this.creationRetry);
    this.creationRetry = null;
    if (!this.s.creation || !creationActive(this.s.creation) || this.s.closing) return;
    const deadline = at ?? performance.now() + this.creationRetryDelay;
    this.creationRetry = setTimeout(() => {
      this.creationRetry = null;
      this.pollCreation();
    }, Math.max(0, deadline - performance.now()));
  }
  private applyCreation(value: TaskCreation): void {
    const current = this.s.creation;
    if (current && current.operation_id !== value.operation_id) return;
    if (this.creationRetry !== null) clearTimeout(this.creationRetry);
    this.creationRetry = null;
    this.creationReadyAt = performance.now();
    this.creationRetryDelay = 1000;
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
        this.adoptCreated(value.result, pending.request, pending.done, { show: !pending.stay });
        // Cleared once the task screen has taken over, so the new task question
        // and its large mark do not come back for a frame.
        this.set({ creation: null });
        break;
      }
      case "cancelled":
        this.creationDone = null;
        this.set({ creation: null });
        break;
      default:
        this.set({ creation: value });
        // Change notifications drive polling; this only covers a missed one.
        if (creationActive(value)) this.scheduleCreationPoll();
    }
  }
  // A created task shows in the focused pane, or in the pane whose chat was
  // handed to a team. One asked for from the floating composer (show false)
  // only joins the sidebar, and the composer closes. VoiceOver hears the start
  // either way: here, or through the sidebar note.
  adoptCreated(value: CreatedTaskReply, request: string | null, done: () => void,
    { from, show = true }: { from?: TaskView; show?: boolean } = {}): void {
    const index = from ? this.s.panes.indexOf(from) : this.s.focus;
    if (from && index === -1) return;
    // Home first: the pane reads from it whether a role still works alone.
    this.updateHome(value.home);
    const row = this.taskRow(value.task_id);
    const name = row ? rowTitle(row) : "New task";
    if (show) {
      this.showInPane(index, value.task_id, false, value.view);
      this.announce(`Started ${name}`);
    } else this.setNote({ kind: "started", ids: [value.task_id], name });
    if (value.run_error) this.set({ error: "Couldn't start the task: " + value.run_error, errorOpensSettings: false });
    if (this.s.newRequest === request) {
      this.attachmentDraftID = crypto.randomUUID();
      this.set({ newRequest: "", newAttachments: [], ...(show ? { screen: "work" as const } : { floatNew: false }) });
      done();
    }
  }
  // A checkout that stopped partway can start over in a new folder; the old files stay.
  // Resolves to the retry on offer, null when there is none, or the read's error.
  loadWorkspaceRetry(id: number): Promise<NonNullable<WorkspaceRetryInfoData["retry"]> | null | { error: unknown }> {
    return call(requests.workspaceRetryInfo(id)).then((value) => {
      if (value.retry) this.set({ workspaceRetry: { task: id, info: value.retry } });
      else if (this.s.workspaceRetry?.task === id) this.set({ workspaceRetry: null });
      return value.retry ?? null;
    }, (error: unknown) => ({ error }));
  }
  // Try again on a creation that stopped. A task the creation kept is retried
  // in place and never created again; a retry that cannot start says why.
  tryCreationAgain(send: () => void): void {
    const creation = this.s.creation;
    if (!creation || creationActive(creation)) return;
    const id = creation.retained_task_id;
    if (id == null) {
      this.dismissCreation();
      send();
      return;
    }
    const loaded = this.s.workspaceRetry?.task === id ? Promise.resolve(this.s.workspaceRetry.info) : this.loadWorkspaceRetry(id);
    void loaded.then((retry) => {
      if (this.s.creation !== creation) return;
      if (retry && "error" in retry) {
        this.failed(retry.error);
        return;
      }
      this.dismissCreation();
      if (retry) this.retryWorkspace();
      else this.openTask(id);
    });
  }
  retryWorkspace(): void {
    const retry = this.s.workspaceRetry;
    if (!retry) return;
    this.submit(requests.retryWorkspace(retry.task, retry.info.token), {}, (value) => {
      this.set({ workspaceRetry: null, retryingTask: retry.task, creation: null });
      this.creationDone = { request: null, done: () => {}, stay: this.s.floatNew };
      this.applyCreation(value);
    });
  }

  // ---- Crews and roles --------------------------------------------------------

  // Saved crews and roles for the pickers; read when they open.
  loadCrews(): void {
    if (!this.s.opened || this.s.closing) return;
    call(requests.crews()).then((value) => this.set({ crews: value }), () => {});
  }
  loadRecords(): void {
    if (!this.s.opened || this.s.closing) return;
    call(requests.recordBook()).then((value) => this.set({ records: value }), () => {});
  }
  // Crew screen edits. Each saved change rereads crews, roles and home rows.
  private crewEdited(): void {
    this.loadCrews();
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
  updateRole(role: RoleRevision, definition: RoleDefinition, formError?: (m: string) => void, done: () => void = () => {}): void {
    this.submit(requests.updateRole(role.reference, definition), { formError }, (saved) => {
      this.receiveRoles([saved]);
      this.crewEdited();
      done();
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
      this.set({ crews: value });
      this.refreshHome();
    });
  }
  // The repository files a saved team's roles read; none when unreadable.
  teamRepoFiles(team: number): Promise<RepoFiles> {
    return call(requests.teamRepoFiles(team)).catch(() => null);
  }
  setTeamRole(team: ExecutionSnapshot, role: number, custom: RoleOverride, formError: (m: string) => void): void {
    this.submit(requests.setTeamRole(team.reference, role, custom), { formError }, () => this.crewEdited());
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
      this.loadCrews();
      // Its panes read the task's team again, to say "Saved as".
      for (const pane of this.s.panes) if (pane.id === task) pane.teamSaved();
    });
  }
  // Saves a copy of a team under another name.
  saveTeam(source: ExecutionReference, name: string): void {
    this.submit(requests.copyTeam(source, name), {}, (home) => {
      this.updateHome(home);
      this.loadCrews();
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
      this.set({ crews: value });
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

  refreshTrash(before?: number): void {
    if (!this.s.opened || this.s.closing) return;
    call(requests.trash(before)).then((value) => this.set({ trash: value }), (error) => this.failed(error));
  }
  renameTask(id: number, title: string): void {
    this.submit(requests.renameTask(id, title), {}, (home) => this.updateHome(home));
  }
  // One request per task, in order, under one busy span; Home is applied once
  // after the last.
  archiveTasks(ids: readonly number[], archived = true): void {
    if (ids.length === 0) return;
    // One request per task in order; the host runs them one at a time anyway.
    const each = async () => {
      let home: HomeReply | null = null;
      for (const id of ids) home = await call(requests.archiveTask(id, archived));
      return home as HomeReply;
    };
    this.submit(each, {}, (home) => {
      // The core closed the view and won't open it again until Restore, so
      // the pane leaves as with Trash. The draft stays for that Restore.
      if (archived) for (const id of ids) this.dropPane(id);
      this.updateHome(home);
      this.reloadOlderTasks();
      this.refreshArchive();
    });
  }
  refreshArchive(): void {
    call(requests.archive()).then((value) => this.set({ archive: value }), () => {});
  }
  trashTask(id: number): void {
    if (this.s.busy || this.s.closing) return;
    this.set({ busy: true, error: null, errorOpensSettings: false });
    call(requests.trashTask(id)).then(
      (home) => {
        this.dropPane(id);
        this.drafts.delete(id);
        this.markDrafted(id);
        this.attachmentDrafts.delete(id);
        this.sheetDrafts.delete(id);
        this.explainedRewinds.delete(id);
        this.messageReceipts.delete(id);
        this.updateHome(home);
        this.reloadOlderTasks();
        this.refreshTrash();
        this.refreshArchive();
        this.finishedRequest();
      },
      (error) => {
        this.failed(error);
        this.finishedRequest();
      },
    );
  }
  // No ID empties Trash.
  deleteTrashed(id?: number): void {
    this.submit(requests.deleteTrashed(id), {}, (value) => this.set({ trash: value }));
  }
  restoreTask(id: number): void {
    this.submit(requests.restoreTask(id), {}, (home) => {
      this.updateHome(home);
      this.reloadOlderTasks();
      this.refreshTrash();
    });
  }

  // ---- Attachments ---------------------------------------------------------------

  // The host copies the file into app data, so the source can go away.
  // A work folder's files for @ mentions, read again once a list opens after
  // a short while so new files show up. Failures leave the list empty. Lists
  // past that while leave as a new one is read, so only recent folders' stay.
  private folderFiles = new Map<string, { at: number; list: Promise<readonly WorkspaceEntry[]> }>();
  mentionFiles(folder: string): Promise<readonly WorkspaceEntry[]> {
    const now = Date.now();
    const cached = this.folderFiles.get(folder);
    if (cached && now - cached.at < MENTION_FILES_FRESH) return cached.list;
    dropStale(this.folderFiles, now - MENTION_FILES_FRESH);
    const list = call(requests.workspaceFiles(folder)).then((reply) => reply.entries, () => []);
    this.folderFiles.set(folder, { at: now, list });
    return list;
  }
  // An attachment joins the new task's draft, or a task's draft in the pane that shows it.
  attach(source: string, owner: number | "new", done: () => void = () => {}): void {
    call(requests.importAttachment(source, owner === "new" ? { draftID: this.attachmentDraftID } : { taskID: owner })).then(
      (record) => {
        done();
        const item = { id: record.id, name: record.name, path: record.path };
        if (owner === "new") {
          this.set({ newAttachments: [...this.s.newAttachments, item] });
        } else {
          const list = [...(this.attachmentDrafts.get(owner) ?? []), item];
          this.attachmentDrafts.set(owner, list);
          this.pane(owner)?.attached(list);
        }
      },
      (error) => {
        done();
        this.failed(error);
      },
    );
  }
  removeTaskAttachment(task: number, id: string): TaskAttachment[] {
    const list = (this.attachmentDrafts.get(task) ?? []).filter((a) => a.id !== id);
    this.attachmentDrafts.set(task, list);
    return list;
  }
  removeNewAttachment(id: string): void {
    this.set({ newAttachments: this.s.newAttachments.filter((a) => a.id !== id) });
    void call(requests.discardDraftAttachment(id, this.attachmentDraftID)).catch(() => {});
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
  // A note the user wrote in the browser: its text joins the task's draft and
  // its picture is attached, and the user sends it to the Lead as any message.
  browserNote(note: ShellEvents["browser-note"]): void {
    if (this.s.closing) return;
    const task = note.task_id;
    const add = (draft: string) => (draft.trim() ? `${draft}\n\n${note.text}` : note.text);
    const pane = this.pane(task);
    if (pane) {
      pane.setDraft(add(pane.store.state.draft));
      this.focusPane(this.s.panes.indexOf(pane));
    } else {
      this.rememberDraft(task, add(this.drafts.get(task) ?? ""));
      this.openTask(task);
    }
    for (const path of note.paths) this.attach(path, task, () => void native.discardPasted(path));
  }

  // ---- Sheet drafts ---------------------------------------------------------------

  // The draft of a task's sheet for one request (app/sheet.ts sheetKey).
  sheetDraft(task: number, key: string): SheetDraft {
    let drafts = this.sheetDrafts.get(task);
    if (!drafts) this.sheetDrafts.set(task, (drafts = new Map()));
    let draft = drafts.get(key);
    if (!draft) drafts.set(key, (draft = new SheetDraft(key)));
    return draft;
  }
  // A request that is answered, withdrawn or replaced takes its draft along;
  // one waiting behind another keeps it.
  dropStaleSheet(task: number, control: ControlSnapshot): void {
    const drafts = this.sheetDrafts.get(task);
    if (!drafts) return;
    const standing = new Set(sheetKeys(control));
    for (const key of drafts.keys()) if (!standing.has(key)) drafts.delete(key);
  }

  // ---- Quitting -----------------------------------------------------------------

  // Let an admitted change finish its response and any chained saves before
  // freezing admission; cancelling Quit must not lose their callbacks. Then
  // freeze admission before the authoritative read, so a new Run cannot be
  // queued behind an empty snapshot but ahead of shutdown.
  async checkShutdown(): Promise<ShutdownStatus> {
    while (this.s.busy || this.s.panes.some((pane) => pane.store.state.busy)) await new Promise((done) => setTimeout(done, 100));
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
    if (this.creationRetry !== null) clearTimeout(this.creationRetry);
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


export function creationActive(creation: TaskCreation): boolean {
  return ["preparing", "creating", "stopping"].includes(creation.state);
}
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
// Some saved account is signed in and passed its last check.
export function hasWorkingAccount(home: HomeReply): boolean {
  return home.clients.some((c) => c.account != null && !c.connection_error);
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
// Deleted or expired; the next maintenance pass removes it.
export function trashRemoving(row: TrashReply["tasks"][number]): boolean {
  return row.purging || row.expires_ms <= Date.now();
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
