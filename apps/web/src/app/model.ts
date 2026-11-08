// The page's app state and its link to the core: what the screens show and
// when they read the core. The shell keeps only the window and macOS services.
import { fly } from "./flight";
import { call, native, NativeFailure, type ShellEvents } from "../native/host";
import { actions, requests, type LimitChoice, type NativeRequest, type RoleBinding, type TaskAction, type TeamApproval } from "../native/requests";
import type { JSONValue } from "../native/schema";
import type {
  AccountUse, ApprovalPrompt, ArchiveReply, ChatSettingsReply, ClientConfiguration, ControlSnapshot, CreatedTaskReply,
  CLIConnectionProgress, CrewsReply, Effort, ElicitationDecision, ExecutionSnapshot, HomeReply, ModelCapability, ModelIdentity, ProjectInfoReply,
  ProviderConnectionInfo, ProviderUsage, QuestionOption, RoleDefinition, RoleIdentity, RoleReference, RoleRevision, RoleSymbol, ShutdownStatus,
  StorageStatus, TaskCreation, TaskPlanData, TaskRow, TaskServersReply, TaskUsageReport, TaskViewReply, ThreadBatch,
  TrashReply, UsageAccount, WorkspaceChanges, WorkspaceLocation, WorkspaceRestoreStatus, WorkspaceRetryInfoData, Who,
} from "../native/types";
import { menuBarTasks, TaskAlerts } from "./alerts";
import { basename, sameModel, usageFresh } from "./format";
import type { WorkspaceEntry } from "./mention";
import { Store } from "./store";
import { ThreadStore } from "./thread";

export type Screen = "work" | "newTask" | "settings" | "teams";

export interface QueuedMessage {
  readonly id: number;
  readonly text: string;
  // The core decides; a message about to be delivered can refuse changes.
  readonly editable: boolean;
}
export interface TaskAttachment {
  readonly id: string;
  readonly name: string;
  readonly path: string;
}

export const AUTO: Who = { kind: "auto" };

export interface TaskCrew {
  readonly name: string | null;
  readonly lead: ModelIdentity | null;
  readonly members: readonly {
    symbol: RoleSymbol; name: string; model: ModelIdentity | null; effort: Effort | null; lead: boolean;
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
  // Set for the full diff, shown as colored patches instead of raw text.
  readonly changes: WorkspaceChanges | null;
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
  readonly connected: boolean;
  readonly startupFailure: string | null;
  readonly error: string | null;
  // The error is about folder access, which System Settings grants.
  readonly errorOpensSettings: boolean;
  readonly screen: Screen;
  readonly selected: number | null;
  readonly control: ControlSnapshot | null;
  readonly report: TaskUsageReport | null;
  // Bumped whenever the thread store changes.
  readonly threadVersion: number;
  // Counts openTask calls: opening the shown task again goes back to its Lead
  // conversation and closes any role conversation or panel file.
  readonly selectionRevision: number;
  readonly historyLoading: boolean;
  readonly queued: readonly QueuedMessage[];
  // Right pane: where the task works and what it changed. Changes reload only
  // when a chapter ends or the task opens, not on every poll.
  readonly workspace: WorkspaceLocation | null;
  readonly workspaceRestore: WorkspaceRestoreStatus | null;
  readonly changes: WorkspaceChanges | null;
  // Why the latest read of the changes failed; the last list stays on screen.
  readonly changesError: string | null;
  // The open task's crew and Lead model.
  readonly taskCrew: TaskCrew | null;
  readonly taskPlan: TaskPlanData | null;
  readonly draft: string;
  readonly attachments: readonly TaskAttachment[];
  readonly chatSettings: ChatSettingsReply | null;
  readonly servers: TaskServersReply["servers"];
  readonly workspaceRetry: { task: number; info: NonNullable<WorkspaceRetryInfoData["retry"]> } | null;
  readonly retryingTask: number | null;
  readonly crews: CrewsReply | null;
  // New task draft: the request, who works, the folder and the starting branch.
  readonly newRequest: string;
  readonly newChoice: Who;
  readonly project: string;
  // Empty means the repository's default branch, resolved when the task is created.
  readonly base: string;
  readonly projectInfo: ProjectInfoReply | null;
  readonly newAttachments: readonly TaskAttachment[];
  // The one background creation the host allows; kept across navigation.
  readonly creation: TaskCreation | null;
  // One-line notes about how a task started, such as a failed fetch.
  readonly startNotices: Readonly<Record<number, string>>;
  readonly trash: TrashReply | null;
  readonly archive: ArchiveReply | null;
  readonly detail: Detail | null;
  // Accounts whose usage the core is reading, or that were just asked for.
  readonly usageAsked: readonly string[];
  readonly visible: boolean;
  readonly active: boolean;
}

// Change scopes the core reports.
export const Scope = { task: 1, home: 2, storage: 4, all: 7 } as const;

// One scheduled read: needed, in flight, and when it may run again after a failure.
class RefreshRead {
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

// Prompts answered in a form card whose draft the model keeps until the
// prompt changes: MCP elicitations and Codex and Claude user-input questions.
// Product decision: a folder's file list is read again after ten seconds.
const MENTION_FILES_FRESH = 10_000;

export function answersInCard(kind: string): boolean {
  return kind === "mcp_elicitation" || kind === "codex_user_input" || kind === "claude_user_input";
}

export class AppModel {
  readonly store = new Store<AppState>({
    home: null, older: { rows: [], cursor: null, pages: 0, more: false, loading: false },
    storage: null, opened: false, closing: false, busy: false, connected: false, startupFailure: null, error: null,
    errorOpensSettings: false, screen: "work", selected: null, control: null, report: null,
    threadVersion: 0, selectionRevision: 0, historyLoading: false, queued: [], workspace: null, workspaceRestore: null, changes: null,
    changesError: null, taskCrew: null, taskPlan: null, draft: "", attachments: [], chatSettings: null, servers: [],
    workspaceRetry: null, retryingTask: null, crews: null, newRequest: "", newChoice: AUTO, project: "", base: "",
    projectInfo: null, newAttachments: [], creation: null, startNotices: {}, trash: null, archive: null, detail: null,
    usageAsked: [], visible: true, active: true,
  });
  thread = new ThreadStore();
  // Why a page needs this: the store holds plain values; the thread store mutates in place.
  private get s(): AppState {
    return this.store.state;
  }
  private set(patch: Partial<AppState>): void {
    this.store.set(patch);
    // The task shown to an active app clears its delivered notification as
    // soon as it shows, not at the next Home read.
    if (("visible" in patch || "screen" in patch || "selected" in patch || "active" in patch) && this.s.home) {
      this.notificationsSeen(this.s.home);
    }
  }
  private notificationsSeen(home: HomeReply): void {
    const prefs = home.notifications;
    // Ask for permission once there is work to hear about, not on an empty first run.
    const ask = home.notification_tasks.length > 0
      && [prefs.response_needed, prefs.completed, prefs.failed].some((delivery) => delivery !== "off");
    void native.notificationsSeen(this.s.active ? this.showing() : null, ask);
  }
  private showing(): number | null {
    return this.s.visible && this.s.screen === "work" ? this.s.selected : null;
  }

  private taskRefresh = new RefreshRead();
  private homeRefresh = new RefreshRead();
  private storageRefresh = new RefreshRead();
  private changesRefresh = new RefreshRead();
  private executionRefresh = new RefreshRead();
  private refreshTimer: ReturnType<typeof setTimeout> | null = null;
  private refreshDeadline: number | null = null;
  private needsReattach = false;
  private reattachRequested = false;
  private generation = 0;
  private reportRevision: number | null = null;
  private changesKey: string | null = null;
  // The task and team copy the execution snapshot was read for; a team change reads it again.
  private executionLoaded: string | null = null;
  private executionMembers = new Map<string, { name: string; symbol: RoleSymbol }>();
  private drafts = new Map<number, string>();
  private attachmentDrafts = new Map<number, TaskAttachment[]>();
  private messageReceipts = new Map<number, { text: string; reply: number | null; id: string }>();
  // Set once the user picks a folder or No folder; until then Home's last choice is used.
  private projectChosen = false;
  private creationDone: { request: string | null; done: () => void } | null = null;
  private creationPolling = false;
  private creationRetry: ReturnType<typeof setTimeout> | null = null;
  private creationRetryDelay = 1000;
  private creationReadyAt = 0;
  private pendingNotificationTask: number | null = null;
  private usageRequested = new Map<string, number>();
  private alerts = new TaskAlerts();
  attachmentDraftID = crypto.randomUUID();
  // Live drafts of platform questions, per task, while that request is pending.
  private elicitationDrafts = new Map<number, ElicitationDraft>();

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
    return state.connected && !state.busy && !state.closing;
  }
  // A finished task that changed files ends on the file card.
  showsChangedFiles(state = this.s): boolean {
    const row = this.taskRows(state).find((r) => r.id === state.selected);
    return state.control?.running === false && row?.status?.kind === "done" && (state.changes?.files.length ?? 0) > 0;
  }
  waitsForUser(state = this.s): boolean {
    const control = state.control;
    if (!control) return false;
    return control.pending !== null || (control.recovery !== null && control.running !== true)
      || control.limit_question !== null || control.workspace_conflict !== null
      || (control.question ?? "").trim() !== "";
  }
  // The role a waiting request came from: the one at work, since the Lead waits on
  // the role it called. A question in the thread is the Lead's.
  askingRole(state = this.s): { name: string; symbol: RoleSymbol } {
    const role = state.control?.requesting_role;
    if (role) return { name: role.name, symbol: role.symbol };
    const items = this.thread.items;
    for (let i = items.length - 1; i >= 0; i--) {
      const entry = items[i]!;
      if ("branch" in entry.value && entry.value.branch._0.state === "now") {
        return { name: entry.value.branch._0.role, symbol: entry.value.branch._0.symbol };
      }
    }
    return { name: "Lead", symbol: "compass" };
  }
  roleLabel(id: string): { name: string; symbol: RoleSymbol | null } {
    const member = this.executionMembers.get(id);
    if (member) return member;
    for (const entry of this.thread.entries.values()) {
      const role = entry.render.role;
      if (role && role.id === id) return { name: role.name ?? id, symbol: role.symbol ?? null };
    }
    return { name: id, symbol: null };
  }
  // The name a project goes by: the user's, else its folder's.
  projectName(path: string): string {
    return this.s.home?.project_preferences[path]?.display_name ?? (basename(path) || path);
  }
  // The model a chat runs on.
  chatModel(): { provider: string; model: string } | null {
    const items = this.thread.items;
    for (let i = items.length - 1; i >= 0; i--) {
      const entry = items[i]!;
      if ("lead" in entry.value && entry.value.lead._0.model !== "") {
        return { provider: entry.value.lead._0.provider, model: entry.value.lead._0.model };
      }
    }
    return null;
  }
  savedTeams(state = this.s): ExecutionSnapshot[] {
    return state.crews?.crews.flatMap((crew) => (crew.kind === "team" ? [crew.value] : [])) ?? [];
  }
  // Models a role or chat can pick. Antigravity runs no roles here.
  modelChoices(state = this.s): ModelCapability[] {
    return (state.crews?.models ?? []).filter((c) => c.model.provider !== "antigravity");
  }
  // The Lead's role, from the default team; every new team starts with it.
  leadRoleReference(state = this.s): RoleReference | null {
    const team = this.savedTeams(state).find((t) => t.reference.id === state.home?.default_team.id);
    const orchestrator = team?.config.orchestrator;
    return team?.config.roles.find((member) => member.id === orchestrator)?.definition ?? null;
  }
  roleList(state = this.s): RoleRevision[] {
    return state.crews?.crews.flatMap((crew) => (crew.kind === "role" ? [crew.value] : [])) ?? [];
  }
  canRestoreFiles(state = this.s): boolean {
    return this.canAct(state) && !this.restoringFiles && state.control?.running === false && state.control.recovery === null
      && state.workspace?.mode === "git_worktree" && state.workspace.retired !== true;
  }
  restoringFiles = false;
  // The work folder while it still exists on disk; a retired checkout has only its record.
  openWorkspacePath(state = this.s): string | null {
    return state.workspace?.retired === true ? null : state.workspace?.path ?? null;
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
      .map((a) => this.usageDue(usageKey(a.provider, a.account), observedMS(this.savedUsage(a)), now));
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
      const observed = observedMS(usages.find((u) => usageKey(u.provider, u.account) === key));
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
  // The windows the sidebar gauge shows. Known spans come first; a reported
  // cap remains visible without a duration. Uncapped, duration-free meters
  // such as usage credits stay in the popover.
  sharedWindows(usage: ProviderUsage): ProviderUsage["windows"][number][] {
    return usage.windows
      .filter((w) => w.scope == null && ((w.duration_minutes ?? 0) > 0 || this.cap(usage.provider, usage.account, w.window) !== null))
      .sort((a, b) => (a.duration_minutes ?? Infinity) - (b.duration_minutes ?? Infinity));
  }
  // Connected accounts of a usage provider (openai, anthropic, google).
  accounts(provider: string): ClientConfiguration[] {
    return (this.s.home?.clients ?? []).filter((c) => providers.usage(c.provider) === provider && c.account != null);
  }
  // The name a user gave an account; the CLI's own login has none.
  accountLabel(provider: string, account: string): string {
    return this.s.home?.clients.find((c) => providers.usage(c.provider) === provider && c.account === account)?.label ?? "Default";
  }
  // With one account, a provider's name is enough; with more, the account name says which.
  usageName(usage: ProviderUsage): string {
    return this.accounts(usage.provider).length > 1 ? this.accountLabel(usage.provider, usage.account) : providers.name(usage.provider);
  }

  // ---- Opening, visibility and the refresh schedule --------------------------

  async open(): Promise<void> {
    if (this.s.busy || this.s.opened || this.s.closing) return;
    // Busy from the start, so a second open while the shell answers sends nothing.
    this.set({ error: null, busy: true });
    const boot = await native.bootstrap();
    if (!boot) {
      this.set({ busy: false, startupFailure: "The app host isn't available" });
      return;
    }
    try {
      const home = await call(requests.open(boot.dataDirectory));
      this.finishedRequest();
      this.set({ opened: true, startupFailure: null });
      this.updateHome(home);
      this.refreshUsage(this.scheduledUsage(), true);
      this.requestRefresh(Scope.all);
      this.openPendingNotificationTask();
    } catch (error) {
      this.finishedRequest();
      this.set({ startupFailure: message(error) });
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
    if (!this.openPendingNotificationTask()) {
      if (this.s.busy) this.reattachRequested = true;
      else if (this.s.selected !== null) this.openTask(this.s.selected);
    }
    this.requestRefresh(Scope.all);
  }
  private detached(): void {
    this.rememberDraft();
    this.generation++;
    this.needsReattach = true;
    this.taskRefresh.needed = false;
    this.set({ connected: false });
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
      if (this.s.selected !== null) this.openTask(this.s.selected);
    }
    this.scheduleRefresh();
  }

  changed(scopes: number): void {
    this.requestRefresh(scopes);
  }
  private requestRefresh(scopes: number): void {
    if (!this.s.opened || this.s.closing) return;
    if (scopes & Scope.task) {
      this.pollCreation();
      if (this.s.visible && this.s.selected !== null) this.taskRefresh.needed = true;
    }
    if (scopes & Scope.home) this.homeRefresh.needed = true;
    if (scopes & Scope.storage) this.storageRefresh.needed = true;
    this.scheduleRefresh();
  }
  private scheduleRefresh(): void {
    const s = this.s;
    if (!s.opened || s.closing || s.busy) return;
    const reads = [this.homeRefresh, this.storageRefresh];
    if (s.visible && s.selected !== null) reads.push(this.taskRefresh);
    if (s.visible && s.connected && s.control) reads.push(this.changesRefresh, this.executionRefresh);
    const deadlines = reads.filter((r) => r.needed && !r.inFlight).map((r) => r.readyAt);
    const usage = this.nextUsageRead();
    if (usage !== null) deadlines.push(usage);
    if (deadlines.length === 0) return;
    const deadline = Math.max(Math.min(...deadlines), performance.now() + 100);
    if (this.refreshDeadline !== null && this.refreshDeadline <= deadline) return;
    if (this.refreshTimer !== null) clearTimeout(this.refreshTimer);
    this.refreshDeadline = deadline;
    // One timer and at most one outstanding read of each scope. Failed reads
    // back off independently; a missing task view cannot freeze the app summary.
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = null;
      this.refreshDeadline = null;
      const s = this.s;
      if (!s.opened || s.closing || s.busy) return;
      if (s.visible && s.active) this.refreshUsage(this.scheduledUsage());
      if (this.homeRefresh.ready) this.readHome();
      if (this.storageRefresh.ready) this.readStorage();
      if (this.taskRefresh.ready && s.visible) this.poll();
      if (s.visible && s.connected && s.selected !== null && s.control) {
        if (this.changesRefresh.ready) this.loadChanges(s.control.session);
        if (this.executionRefresh.ready) this.loadExecution(s.selected, s.control.session);
      }
      this.scheduleRefresh();
    }, deadline - performance.now());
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
    if (!this.projectChosen) {
      const who = home.new_task_defaults?.who;
      if (who) this.set({ newChoice: who });
      // Read the folder again only when it changes. Every Home refresh would
      // otherwise take the Git lock while a role's snapshot may hold it.
      const project = home.new_task_defaults?.project ?? this.s.project;
      if (project !== this.s.project || (project !== "" && this.s.projectInfo === null)) this.selectProject(project, false);
    }
    // A new task opens before Home lists it; its role's model is read once it does.
    const selected = this.s.selected;
    if (this.isAlone(selected) && this.s.chatSettings?.task_id !== selected) this.loadChatSettings();
    // The Dock badge and the menu bar item count tasks waiting for the user;
    // running work keeps the Mac awake and shows in the menu bar item.
    void native.setStatus(home.response_needed, (home.active_tasks ?? 0) > 0, menuBarTasks(home));
    this.notify(home);
  }
  // A task that starts waiting, finishes or fails posts a notification.
  private notify(home: HomeReply): void {
    this.notificationsSeen(home);
    for (const alert of this.alerts.update(home.notification_tasks, home.notifications, this.showing(), this.s.active)) {
      void native.notify(alert.task, alert.title, alert.body, alert.sound);
    }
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
    this.set({ screen });
  }
  // New task from anywhere, by button or ⌘N: no request and the default branch,
  // with the last team and folder.
  startNewTask(): void {
    if (this.s.closing) return;
    for (const item of this.s.newAttachments) this.removeAttachment(item.id, true);
    this.attachmentDraftID = crypto.randomUUID();
    this.set({ newRequest: "", base: "", screen: "newTask" });
  }
  setNewRequest(text: string): void {
    this.set({ newRequest: text });
  }
  setDraft(text: string): void {
    this.set({ draft: text });
  }
  setNewChoice(choice: Who): void {
    this.set({ newChoice: choice });
  }
  setBase(base: string): void {
    this.set({ base });
  }

  // Read the project's branches; a new project starts from its default branch.
  selectProject(path: string, chosen = true): void {
    if (chosen) this.projectChosen = true;
    this.set({ project: path, projectInfo: null, ...(this.s.project !== path ? { base: "" } : {}) });
    if (!this.s.opened || this.s.closing || path === "") return;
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
  askForFolder(): Promise<string | null> {
    return native.pickFolder();
  }
  async pickFolder(): Promise<void> {
    const path = await this.askForFolder();
    if (path) this.selectProject(path);
  }

  // ---- The open task ---------------------------------------------------------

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
  private rememberDraft(): void {
    if (this.s.selected !== null) this.drafts.set(this.s.selected, this.s.draft);
  }
  openTask(id: number, prepare = false): void {
    if (this.s.busy || this.s.closing) return;
    this.rememberDraft();
    const epoch = ++this.generation;
    this.needsReattach = false;
    this.taskRefresh.resetRetry();
    this.changesRefresh.resetRetry();
    this.executionRefresh.resetRetry();
    this.reportRevision = null;
    this.thread = new ThreadStore();
    this.restoringFiles = false;
    this.rewindFailure = null;
    this.rewindFailureCheckpoint = null;
    this.changesKey = null;
    this.executionMembers = new Map();
    this.executionLoaded = null;
    this.set({
      historyLoading: false, selected: id, selectionRevision: this.s.selectionRevision + 1, screen: "work",
      draft: this.drafts.get(id) ?? "", attachments: this.attachmentDrafts.get(id) ?? [], connected: false, busy: true,
      control: null, report: null, threadVersion: this.s.threadVersion + 1, workspace: null, workspaceRestore: null,
      changes: null, changesError: null, taskCrew: null, queued: [], taskPlan: null, chatSettings: null, servers: [],
    });
    const request = prepare ? requests.prepareTask(id) : requests.openTask(id);
    call(request).then(
      (value) => {
        this.finishedRequest();
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.applyView(value);
      },
      (error) => {
        this.finishedRequest();
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.failed(error);
        this.needsReattach = true;
        this.taskRefresh.finish(false);
        this.scheduleRefresh();
      },
    );
    // The plan is read once the task's state arrives (applyState).
    if (this.isAlone(id)) this.loadChatSettings();
  }
  private applyState(value: ControlSnapshot, storage: StorageStatus): void {
    // The Lead's own last edits may not open a new chapter, so a run that ends
    // reads its changes once more for the finished-task card.
    if (this.s.control?.running === true && !value.running) {
      this.changesKey = null;
      this.changesRefresh.needed = true;
    }
    const previous = this.s.control;
    if (previous?.workflow_revision !== value.workflow_revision) this.refreshPlan();
    // A new team copy (approved, handed over, or changed elsewhere) means the who chip reads it again.
    if (previous && (previous.crew.id !== value.crew.id || previous.crew.revision !== value.crew.revision)) {
      this.executionRefresh.needed = true;
    }
    this.set({ control: value, storage, connected: true });
    this.dropStaleElicitation(value);
  }
  private applyReport(value: TaskUsageReport | null, revision: number | null | undefined): void {
    if (value) this.set({ report: value });
    this.reportRevision = revision ?? null;
  }
  private applyThread(batch: ThreadBatch): void {
    const next = batch.queued.map((q) => ({ id: q.message_id, text: q.text ?? "", editable: q.editable === true }));
    const same = next.length === this.s.queued.length && next.every((q, i) => {
      const old = this.s.queued[i]!;
      return q.id === old.id && q.text === old.text && q.editable === old.editable;
    });
    // A delivered message moves from the queue into the thread.
    const delivered = this.thread.items.length > 0 && this.s.queued.length > 0
      && !next.some((q) => q.id === this.s.queued[0]!.id);
    const before = this.thread.version;
    this.thread.apply(batch, this.thread.opened ? "changes" : "open");
    // An unchanged poll wakes no screen.
    const publish = () => this.set({
      queued: same ? this.s.queued : next,
      threadVersion: this.thread.version === before ? this.s.threadVersion : this.s.threadVersion + 1,
    });
    const flight = ++this.flights;
    if (delivered) fly(publish, () => flight === this.flights);
    else publish();
  }
  // Counts thread updates, so a move that waits for its first frame never
  // publishes over a newer update.
  private flights = 0;
  private currentChangesKey(): string | null {
    return this.s.selected === null ? null : `${this.s.selected}-${this.thread.changesRevision}`;
  }
  private loadChanges(session: string): void {
    const selected = this.s.selected;
    const key = this.currentChangesKey();
    if (selected === null || key === null || this.changesKey === key) {
      this.changesRefresh.needed = false;
      return;
    }
    this.changesRefresh.needed = true;
    if (!this.changesRefresh.ready || this.s.closing) {
      this.scheduleRefresh();
      return;
    }
    this.changesRefresh.begin();
    const epoch = this.generation;
    call(requests.diff(selected, session)).then(
      (value) => {
        this.changesRefresh.inFlight = false;
        if (this.generation !== epoch || this.s.closing) {
          this.changesRefresh.needed = true;
          return;
        }
        // While a role writes, the comparison is not ready: keep the last files and ask again.
        const updating = value.updating === true;
        this.changesRefresh.finish(!updating);
        if (key !== this.currentChangesKey() || updating) {
          this.changesRefresh.needed = true;
          return;
        }
        this.changesKey = key;
        this.set({ changes: value, changesError: null });
      },
      (error) => {
        this.changesRefresh.inFlight = false;
        if (this.generation !== epoch || this.s.closing) {
          this.changesRefresh.needed = true;
          return;
        }
        this.changesRefresh.finish(false);
        if (key === this.currentChangesKey()) this.set({ changesError: message(error) });
        else this.changesRefresh.needed = true;
      },
    ).finally(() => this.scheduleRefresh());
  }
  private loadExecution(id: number, session: string): void {
    const crew = this.s.control?.crew;
    const key = `${id}:${crew?.id}:${crew?.revision}`;
    if (this.executionLoaded === key) {
      this.executionRefresh.needed = false;
      return;
    }
    this.executionRefresh.needed = true;
    if (!this.executionRefresh.ready || this.s.closing) {
      this.scheduleRefresh();
      return;
    }
    this.executionRefresh.begin();
    const epoch = this.generation;
    call(requests.taskExecution(id, session)).then(
      (snapshot) => {
        this.executionRefresh.inFlight = false;
        if (this.generation !== epoch || this.s.closing) {
          this.executionRefresh.needed = true;
          return;
        }
        this.executionRefresh.finish(true);
        this.executionLoaded = key;
        const config = snapshot.config;
        const lead = config.roles.find((role) => role.id === config.orchestrator);
        this.set({
          taskCrew: {
            name: config.composition === "saved_team" ? config.name : null,
            lead: lead ? memberModel(snapshot, lead) : null,
            members: config.roles.map((role) => ({
              symbol: role.symbol, name: role.name, model: memberModel(snapshot, role), effort: memberEffort(snapshot, role),
              lead: role.id === config.orchestrator,
            })),
          },
        });
        this.executionMembers = new Map(config.roles.map((role) => [role.id, { name: role.name, symbol: role.symbol }]));
      },
      () => {
        this.executionRefresh.inFlight = false;
        if (this.generation !== epoch || this.s.closing) {
          this.executionRefresh.needed = true;
          return;
        }
        this.executionRefresh.finish(false);
      },
    ).finally(() => this.scheduleRefresh());
  }
  private applyView(value: TaskViewReply): void {
    this.applyState(value.control, value.storage);
    this.applyReport(value.report, value.report_revision);
    this.applyThread(value.thread);
    if (this.s.selected !== null) this.loadExecution(this.s.selected, value.control.session);
    this.set({ workspace: value.workspace, workspaceRestore: value.workspace_restore ?? null });
    // Keep recovery actions unavailable until the post-action read has told us
    // whether a backup was saved, including after a failed native action.
    if (!this.s.busy) this.restoringFiles = false;
    const saved = value.workspace_restore;
    if (saved && (restoreFailed(saved) || saved.checkpoint.id !== this.rewindFailureCheckpoint)) this.rewindFailure = null;
    this.loadChanges(value.control.session);
  }
  failed(error: unknown, formError?: (message: string) => void): void {
    const failure = error instanceof NativeFailure ? error : new NativeFailure(message(error));
    if (failure.detail.invalidResponse) {
      this.needsReattach = true;
      this.set({ connected: false });
      if (this.s.visible && this.s.selected !== null) {
        this.taskRefresh.needed = true;
        this.scheduleRefresh();
      }
    }
    if (formError) formError(failure.message);
    else this.set({ error: failure.message, errorOpensSettings: failure.detail.folderAccess !== undefined });
  }
  dismissError(): void {
    this.set({ error: null, errorOpensSettings: false });
  }
  poll(): void {
    this.pollCreation();
    const s = this.s;
    if (!s.visible || !s.opened || s.closing || s.busy || this.taskRefresh.inFlight) return;
    if (s.selected !== null && (this.needsReattach || !s.control)) {
      this.reconnectTask(s.selected);
    } else if (s.selected !== null && s.control) {
      this.readUpdate(requests.poll(s.selected, s.control.session, this.thread.headRevision, this.reportRevision ?? undefined),
        (value) => this.applyView(value));
    } else {
      this.taskRefresh.needed = false;
    }
  }
  // Reattach only the view. Never replay execution, preparation or approvals.
  private reconnectTask(id: number): void {
    this.taskRefresh.begin();
    const epoch = this.generation;
    call(requests.openTask(id)).then(
      (value) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.taskRefresh.finish(true);
        this.needsReattach = false;
        if (this.thread.opened) {
          this.applyState(value.control, value.storage);
          this.applyReport(value.report, value.report_revision);
          // Catch up from the last applied thread revision.
          this.taskRefresh.needed = true;
        } else {
          this.applyView(value);
        }
      },
      (error) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.taskRefresh.finish(false);
        this.failed(error);
      },
    ).finally(() => this.scheduleRefresh());
  }
  private readUpdate<Reply>(request: NativeRequest<Reply>, apply: (value: Reply) => void): void {
    this.taskRefresh.begin();
    const epoch = this.generation;
    call(request).then(
      (value) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.taskRefresh.finish(true);
        apply(value);
      },
      (error) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.s.visible || this.s.closing) return;
        this.taskRefresh.finish(false);
        this.needsReattach = true;
        this.set({ connected: false });
        this.failed(error);
      },
    ).finally(() => this.scheduleRefresh());
  }
  // Earlier history joins the top of the thread as the user scrolls up to it.
  // A read, so it runs beside other requests instead of waiting for them.
  // The reader is back at the end: the rows they read back through leave, as
  // in a newly opened task. Not while a page is on its way: it would join
  // above a gap.
  keepLatest(count = 40): void {
    if (this.s.historyLoading || !this.thread.keepLatest(count)) return;
    this.set({ threadVersion: this.s.threadVersion + 1 });
  }

  earlier(count = 40): void {
    const s = this.s;
    const before = this.thread.firstOrdinal;
    if (!s.opened || s.closing || !this.thread.opened || s.historyLoading || !this.thread.hasEarlier
      || s.selected === null || before === undefined) return;
    this.set({ historyLoading: true });
    const epoch = this.generation;
    call(requests.threadEarlier(s.selected, before, count)).then(
      (page) => {
        if (this.generation !== epoch) return;
        if (this.s.closing) return this.set({ historyLoading: false });
        // One update, so the spinner leaves in the render the page joins.
        this.thread.apply(page, "earlier");
        this.set({ historyLoading: false, threadVersion: this.s.threadVersion + 1 });
      },
      (error) => {
        if (this.generation !== epoch) return;
        this.set({ historyLoading: false });
        if (!this.s.closing) this.failed(error);
      },
    );
  }

  // ---- Actions -------------------------------------------------------------

  // Runs a state-changing request; one runs at a time, and quitting waits for it.
  private submit<Reply>(
    request: NativeRequest<Reply>, options: { taskScoped?: boolean; onFailure?: () => void; formError?: (m: string) => void },
    success: (value: Reply) => void,
  ): void {
    if (this.s.busy || this.s.closing) return;
    this.set({ busy: true, error: null, errorOpensSettings: false });
    const epoch = this.generation;
    call(request).then(
      (value) => {
        this.finishedRequest();
        if (this.s.closing || (options.taskScoped && (this.generation !== epoch || !this.s.visible))) return;
        success(value);
      },
      (error) => {
        this.finishedRequest();
        if (this.s.closing || (options.taskScoped && (this.generation !== epoch || !this.s.visible))) return;
        this.failed(error, options.formError);
        options.onFailure?.();
      },
    );
  }

  action(name: TaskActionName): void {
    const { selected, control } = this.s;
    if (!this.canAct() || selected === null || !control) return;
    const base = { session: control.session, revision: control.revision };
    const workflow = { ...base, workflow: control.workflow_revision };
    let action: TaskAction;
    switch (name.kind) {
      case "run": action = actions.run(workflow); break;
      case "resume": action = actions.resume(workflow); break;
      case "reconcileWorkspace":
        if (control.workspace_conflict === null) return;
        action = actions.reconcileWorkspace({ ...workflow, checkpoint: control.workspace_conflict });
        break;
      case "cancel": action = actions.cancel({ ...workflow, owner: control.recovery ?? undefined }); break;
      case "recover":
        if (!control.recovery) return;
        action = actions.recover({ ...workflow, owner: control.recovery });
        break;
      case "respond":
        if (!control.pending) return;
        action = actions.respond({ ...base, request: control.pending.id, accept: name.accept });
        break;
      case "respondNative":
        if (!control.pending) return;
        action = actions.respondNative({
          ...base, request: control.pending.id, response: name.response, instructions: name.instructions,
        });
        break;
      case "stopRole": action = actions.stopRole({ ...base, attempt: name.attempt }); break;
      case "respondElicitation":
        if (!control.pending || !answersInCard(control.pending.kind)) return;
        action = actions.respondElicitation({
          ...base, request: control.pending.id, decision: name.decision,
          content: name.decision === "accept" ? (name.content ?? undefined) : undefined,
        });
        break;
      case "answerLimit":
        if (!control.limit_question) return;
        action = actions.answerLimit({ ...workflow, choice: name.choice });
        break;
      case "approveTeam":
        if (!control.team_proposal) return;
        action = actions.approveTeam({ ...workflow, team: name.team });
        break;
    }
    this.submit(requests.action(selected, action), { taskScoped: true }, (value) => {
      this.set({ control: value.control });
      this.poll();
      this.refreshHome();
    });
  }
  // expected_text makes the core refuse a change to text that moved on meanwhile.
  editQueued(item: QueuedMessage, text: string): void {
    const { selected, control } = this.s;
    if (selected === null || !control || !item.editable || text === item.text || text.trim() === "") return;
    this.submit(requests.action(selected, actions.editPendingMessage({
      session: control.session, id: item.id, expectedText: item.text, text,
    })), { taskScoped: true }, (value) => {
      this.set({ control: value.control });
      this.poll();
    });
  }
  deleteQueued(item: QueuedMessage): void {
    const { selected, control } = this.s;
    if (selected === null || !control || !item.editable) return;
    this.submit(requests.action(selected, actions.deletePendingMessage({
      session: control.session, id: item.id, expectedText: item.text,
    })), { taskScoped: true }, (value) => {
      this.set({ control: value.control });
      this.poll();
    });
  }
  sendMessage(): void {
    const { selected, draft, attachments } = this.s;
    if (attachments.length === 0 || selected === null) return this.send(draft, draft);
    const composed = draft;
    call(requests.attachmentInput(selected, attachments.map((a) => a.id))).then(
      (input) => { if (this.s.selected === selected) this.send(composed + input.text, composed); },
      (error) => { if (this.s.selected === selected) this.failed(error); },
    );
  }
  // A chosen option answers exactly like typing its label; the draft stays as it is.
  answer(option: QuestionOption): void {
    this.send(option.label);
  }
  answerText(text: string): void {
    this.send(text);
  }
  // Diff comments go as an ordinary message: the core queues it while the task
  // runs and starts a turn when it is idle. Never as an answer to a question.
  canSendReview(state = this.s): boolean {
    return this.canAct(state) && state.control !== null && !this.waitsForUser(state);
  }
  sendReview(text: string, sent: () => void): void {
    if (this.canSendReview()) this.send(text, undefined, sent);
  }
  private send(text: string, composedDraft?: string, sent?: () => void): void {
    const { selected, control } = this.s;
    if (!this.canAct() || selected === null || !control || text.trim() === "") return;
    const reply = control.question === null && control.limit_question === null ? null : control.workflow_revision;
    // A failed response may follow a committed answer. Keep its original
    // question and identity even after a refresh shows the next workflow state.
    if (this.messageReceipts.get(selected)?.text !== text) {
      this.messageReceipts.set(selected, { text, reply, id: crypto.randomUUID().toUpperCase() });
    }
    const receipt = this.messageReceipts.get(selected)!;
    this.set({ busy: true });
    const epoch = this.generation;
    call(requests.action(selected, actions.message({
      session: control.session, id: receipt.id, text, reply: receipt.reply ?? undefined,
    }))).then(
      (value) => {
        this.finishedRequest();
        this.messageReceipts.delete(selected);
        sent?.();
        const draftText = composedDraft ?? text;
        if (this.drafts.get(selected) === draftText) this.drafts.set(selected, "");
        if (this.s.selected === selected && this.s.draft === draftText) {
          this.set({ draft: "" });
          if (composedDraft !== undefined) {
            this.attachmentDrafts.delete(selected);
            this.set({ attachments: [] });
          }
        }
        if (this.generation === epoch && this.s.visible) {
          this.set({ control: value.control });
          this.poll();
          this.refreshHome();
        }
      },
      (error) => {
        this.finishedRequest();
        const stale = error instanceof NativeFailure && error.detail.staleQuestion === true;
        if (stale) this.messageReceipts.delete(selected);
        this.failed(error);
        if (stale) this.poll();
      },
    );
  }

  // ---- Workspace restore ------------------------------------------------------

  rewindFailure: { attempt: number; role: string; message: string; undo: number | null } | null = null;
  private rewindFailureCheckpoint: number | null = null;
  workspaceRestoreNotice(state = this.s): WorkspaceRestoreStatus | null {
    const status = state.workspaceRestore;
    if (!status) return null;
    return restoreFailed(status) || (!status.execution_started && state.control?.running !== true) ? status : null;
  }
  rewindFiles(attempt: number, role: string, checkpoint: number): void {
    this.restoreFiles(attempt, role, checkpoint, null);
  }
  recoverFiles(): void {
    const failure = this.rewindFailure;
    const { selected, control } = this.s;
    if (failure) {
      // A rejection before a durable receipt needs fresh optimistic-lock tokens.
      if (!this.canRestoreFiles() || selected === null || !control) return;
      this.submit(requests.attemptSnapshots(selected, control.session, failure.attempt), { taskScoped: true }, (value) => {
        if (value.checkpoint_id != null) this.restoreFiles(failure.attempt, failure.role, value.checkpoint_id, failure.undo);
      });
      return;
    }
    const status = this.s.workspaceRestore;
    const restore = status?.checkpoint.workspace_snapshot?.restore;
    if (status && restore && restoreAction(status) !== null) {
      const undo = status.checkpoint.workspace_snapshot?.commit != null ? status.checkpoint.id : (restore.undo_of ?? null);
      this.restoreFiles(restore.attempt_id, status.role, status.checkpoint_id, undo);
    }
  }
  private restoreFiles(attempt: number, role: string, checkpoint: number, undo: number | null): void {
    const { selected, control } = this.s;
    if (!this.canRestoreFiles() || selected === null || !control) return;
    const workflow = { session: control.session, revision: control.revision, workflow: control.workflow_revision };
    const action = undo !== null
      ? actions.undoWorkspaceRestore({ ...workflow, checkpoint, restore: undo })
      : actions.restoreAttempt({ ...workflow, checkpoint, attempt });
    this.restoringFiles = true;
    this.rewindFailureCheckpoint = this.s.workspaceRestore?.checkpoint.id ?? null;
    this.rewindFailure = null;
    this.submit(requests.action(selected, action), {
      taskScoped: true,
      onFailure: () => this.poll(),
      formError: (message) => { this.rewindFailure = { attempt, role, message, undo }; },
    }, (value) => {
      this.set({ control: value.control });
      this.changesKey = null;
      this.changesRefresh.needed = true;
      this.poll();
    });
  }

  // ---- Settings-like requests ------------------------------------------------

  // Save per-window ceilings keyed by policy provider (openai, anthropic,
  // google). One request runs at a time, so providers are saved in sequence.
  setLimits(changes: readonly { provider: string; account: string | null; limits: Record<string, number> }[]): void {
    const first = changes[0];
    if (!first || this.s.closing) return;
    if (this.s.busy) {
      this.set({ error: "Usage cap wasn't saved. Another request is in progress. Try again.", errorOpensSettings: false });
      return;
    }
    const client = providers.info(first.provider)?.provider ?? first.provider;
    this.submit(requests.setLimits(client, first.account ?? undefined, first.limits), {}, (home) => {
      this.updateHome(home);
      this.setLimits(changes.slice(1));
    });
  }
  setTaskExtensions(enabled: boolean): void {
    this.submit(requests.setTaskExtensions(enabled), {}, (home) => this.updateHome(home));
  }
  // Progress arrives in Home on change notifications; the first cap applies
  // only to a new account and can be changed under usage limits afterwards.
  beginConnection(provider: string, account?: string, executable?: string): void {
    this.submit(requests.beginConnection({ provider, account, executable, maxPercent: 100 }), {}, (home) => this.updateHome(home));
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
    const { newRequest: request, newChoice, project, base, newAttachments } = this.s;
    this.submit(requests.newTask({
      project: project === "" ? undefined : project, base: project === "" ? "" : base, who: newChoice,
      request, attachments: newAttachments.map((a) => a.id),
    }), {}, (value) => {
      this.set({ creation: null });
      this.creationDone = { request, done };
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
        this.adoptCreated(value.result, pending.request, pending.done);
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
  private adoptCreated(value: CreatedTaskReply, request: string | null, done: () => void): void {
    this.rememberDraft();
    this.generation++;
    this.thread = new ThreadStore();
    this.changesKey = null;
    this.executionMembers = new Map();
    this.executionLoaded = null;
    this.set({
      historyLoading: false, selected: value.task_id, draft: "",
      attachments: [], workspace: null, changes: null, changesError: null, taskCrew: null, taskPlan: null,
    });
    this.applyView(value.view);
    this.updateHome(value.home);
    if (value.run_error) this.set({ error: "Saved the task but couldn't run it: " + value.run_error, errorOpensSettings: false });
    if (this.s.newRequest === request) {
      this.attachmentDraftID = crypto.randomUUID();
      this.set({ newRequest: "", newAttachments: [], screen: "work" });
      done();
    }
    this.refreshPlan();
    if (this.isAlone(value.task_id)) this.loadChatSettings();
  }
  // A checkout that stopped partway can start over in a new folder; the old files stay.
  loadWorkspaceRetry(id: number): void {
    call(requests.workspaceRetryInfo(id)).then((value) => {
      if (value.retry) this.set({ workspaceRetry: { task: id, info: value.retry } });
      else if (this.s.workspaceRetry?.task === id) this.set({ workspaceRetry: null });
    }, () => {});
  }
  retryWorkspace(): void {
    const retry = this.s.workspaceRetry;
    if (!retry) return;
    this.submit(requests.retryWorkspace(retry.task, retry.info.token), {}, (value) => {
      this.set({ workspaceRetry: null, retryingTask: retry.task, creation: null });
      this.creationDone = { request: null, done: () => {} };
      this.applyCreation(value);
    });
  }

  // ---- One role alone ----------------------------------------------------------

  // The model of a role working alone, and handing its task to a team. The
  // conversation and its history stay.
  private chatSettingsLoading: number | null = null;
  loadChatSettings(): void {
    const selected = this.s.selected;
    if (selected === null || !this.isAlone(selected)) {
      this.set({ chatSettings: null });
      return;
    }
    if (this.chatSettingsLoading === selected) return;
    this.chatSettingsLoading = selected;
    call(requests.chatSettings(selected)).then(
      (value) => { if (this.s.selected === selected) this.set({ chatSettings: value }); },
      (error) => { if (this.s.selected === selected) this.failed(error); },
    ).finally(() => { if (this.chatSettingsLoading === selected) this.chatSettingsLoading = null; });
  }
  setChatModel(model: ModelIdentity): void {
    // The live snapshot's workflow revision; settings read earlier may be a turn old.
    const { selected, control } = this.s;
    if (selected === null || !control) return;
    this.submit(requests.setChatModel({ taskID: selected, session: control.session, revision: control.workflow_revision, model }), {},
      (value) => this.set({ chatSettings: value }));
  }
  // Without a project the team works where the role worked.
  promoteChat(project?: string): void {
    const { selected, control } = this.s;
    if (selected === null || !control) return;
    this.submit(requests.promoteChat({ taskID: selected, session: control.session, revision: control.workflow_revision, project }), {},
      (value) => {
        this.set({ chatSettings: null });
        this.adoptCreated(value, null, () => {});
      });
  }

  // ---- Servers ---------------------------------------------------------------

  // Servers a role left running. They outlive the role, so the list has its own read.
  loadServers(): void {
    const { selected, control } = this.s;
    if (selected === null || !control) {
      this.set({ servers: [] });
      return;
    }
    call(requests.taskServers(selected, control.session)).then(
      (value) => { if (this.s.selected === selected) this.set({ servers: value.servers }); },
      () => {},
    );
  }
  stopServer(server: TaskServersReply["servers"][number]): void {
    const { selected, control } = this.s;
    if (selected === null || !control) return;
    this.submit(requests.stopServer(selected, control.session, server.reference), {}, (value) => this.set({ servers: value.servers }));
  }
  clearServers(): void {
    this.set({ servers: [] });
  }

  // ---- Crews and roles --------------------------------------------------------

  // Saved crews and roles for the pickers; read when they open.
  loadCrews(): void {
    if (!this.s.opened || this.s.closing) return;
    call(requests.crews()).then((value) => this.set({ crews: value }), () => {});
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
  setCrewMembers(team: ExecutionSnapshot, bindings: readonly RoleBinding[]): void {
    this.submit(requests.updateRoleTeam(team.reference, bindings), {}, () => this.crewEdited());
  }
  createCrew(name: string, bindings: readonly RoleBinding[], done: (team: ExecutionSnapshot) => void = () => {}): void {
    this.submit(requests.createRoleTeam(name, bindings), {}, (team) => {
      this.crewEdited();
      done(team);
    });
  }
  // The host keeps one default: with several crews left, deleting the default
  // needs the user's replacement; with one left, the host picks it.
  deleteCrew(team: ExecutionSnapshot, replacement: number | null): void {
    this.submit(requests.deleteTeam(team.reference, replacement ?? undefined), {}, (value) => {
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

  inspect(reference: Parameters<typeof requests.reference>[2]): void {
    const { selected, control } = this.s;
    if (!this.canAct() || selected === null || !control) return;
    this.submit(requests.reference(selected, control.session, reference), { taskScoped: true },
      (text) => this.set({ detail: { title: "Saved run evidence", text, changes: null } }));
  }
  // The panel already holds the task's changes; asking again could be dropped
  // while another request runs, leaving the button without an answer.
  diff(): void {
    const { changes, selected, control } = this.s;
    if (changes) {
      this.set({ detail: { title: "Task changes", text: "", changes } });
      return;
    }
    if (!this.canAct() || selected === null || !control) return;
    this.submit(requests.diff(selected, control.session), { taskScoped: true }, (value) => {
      this.set({ detail: { title: "Task changes", text: "", changes: value.updating === true ? (this.s.changes ?? value) : value } });
    });
  }
  closeDetail(): void {
    this.set({ detail: null });
  }
  refreshPlan(): void {
    const selected = this.s.selected;
    if (selected === null) return;
    call(requests.taskPlan(selected)).then((plan) => { if (this.s.selected === selected) this.set({ taskPlan: plan }); }, () => {});
  }
  refreshTrash(before?: number): void {
    if (!this.s.opened || this.s.closing) return;
    call(requests.trash(before)).then((value) => this.set({ trash: value }), (error) => this.failed(error));
  }
  renameTask(id: number, title: string): void {
    this.submit(requests.renameTask(id, title), {}, (home) => this.updateHome(home));
  }
  archiveTask(id: number, archived = true): void {
    this.submit(requests.archiveTask(id, archived), {}, (home) => {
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
    if (this.s.selected === id) {
      this.generation++;
      this.set({ connected: false });
    }
    call(requests.trashTask(id)).then(
      (home) => {
        if (this.s.selected === id) {
          this.generation++;
          this.reportRevision = null;
          this.set({ selected: null, control: null, report: null, connected: false, draft: "" });
        }
        this.drafts.delete(id);
        this.elicitationDrafts.delete(id);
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
  // a short while so new files show up. Failures leave the list empty.
  private folderFiles = new Map<string, { at: number; list: Promise<readonly WorkspaceEntry[]> }>();
  mentionFiles(folder: string): Promise<readonly WorkspaceEntry[]> {
    const cached = this.folderFiles.get(folder);
    if (cached && Date.now() - cached.at < MENTION_FILES_FRESH) return cached.list;
    const list = call(requests.workspaceFiles(folder)).then((reply) => reply.entries, () => []);
    this.folderFiles.set(folder, { at: Date.now(), list });
    return list;
  }
  attach(source: string, newTask: boolean, done: () => void = () => {}, task = this.s.selected): void {
    const owner = newTask ? { draftID: this.attachmentDraftID } : { taskID: task ?? undefined };
    call(requests.importAttachment(source, owner)).then(
      (record) => {
        done();
        const item = { id: record.id, name: record.name, path: record.path };
        if (newTask) {
          this.set({ newAttachments: [...this.s.newAttachments, item] });
        } else if (task !== null) {
          const list = [...(this.attachmentDrafts.get(task) ?? []), item];
          this.attachmentDrafts.set(task, list);
          if (this.s.selected === task) this.set({ attachments: list });
        }
      },
      (error) => {
        done();
        this.failed(error);
      },
    );
  }
  // Opens the in-app browser for the shown task: at a server's port on this
  // Mac, or with the task's own development server as its suggested address.
  openBrowser(port?: number): void {
    const row = this.taskRows().find((r) => r.id === this.s.selected);
    if (!row || this.isBare(row.id)) return;
    const url = port === undefined ? undefined : `http://localhost:${port}`;
    native.openBrowser(row.id, row.project, url).catch((error) => this.failed(error));
  }
  // A note the user wrote in the browser: its text joins the task's draft and
  // its picture is attached, and the user sends it to the Lead as any message.
  browserNote(note: ShellEvents["browser-note"]): void {
    if (this.s.closing) return;
    const task = note.task_id;
    const add = (draft: string) => (draft.trim() ? `${draft}\n\n${note.text}` : note.text);
    if (this.s.selected === task) {
      this.setDraft(add(this.s.draft));
    } else {
      this.drafts.set(task, add(this.drafts.get(task) ?? ""));
      this.openTask(task);
    }
    for (const path of note.paths) this.attach(path, false, () => void native.discardPasted(path), task);
  }
  removeAttachment(id: string, newTask: boolean): void {
    if (!newTask) {
      const task = this.s.selected;
      if (task === null) return;
      const list = (this.attachmentDrafts.get(task) ?? []).filter((a) => a.id !== id);
      this.attachmentDrafts.set(task, list);
      this.set({ attachments: list });
      return;
    }
    this.set({ newAttachments: this.s.newAttachments.filter((a) => a.id !== id) });
    void call(requests.discardDraftAttachment(id, this.attachmentDraftID)).catch(() => {});
  }

  // ---- Platform question drafts ----------------------------------------------------

  elicitationDraft(task: number, prompt: ApprovalPrompt): ElicitationDraft {
    const existing = this.elicitationDrafts.get(task);
    const detail = JSON.stringify(prompt.detail);
    if (existing && existing.request === prompt.id && existing.detail === detail) return existing;
    const draft = new ElicitationDraft(prompt.id, detail);
    this.elicitationDrafts.set(task, draft);
    return draft;
  }
  private dropStaleElicitation(control: ControlSnapshot): void {
    const selected = this.s.selected;
    if (selected === null) return;
    const draft = this.elicitationDrafts.get(selected);
    if (!draft) return;
    const pending = control.pending;
    if (!pending || !answersInCard(pending.kind) || pending.id !== draft.request
      || JSON.stringify(pending.detail) !== draft.detail) {
      this.elicitationDrafts.delete(selected);
    }
  }

  // Account names saved with the open task, shown once the provider has several.
  // Names survive renames and removal; Home's are never used.
  taskAccountLabel(identity: ModelIdentity, attempt?: number): string | null {
    const report = this.s.report;
    if (!report) return null;
    const match = [...report.attempts].reverse().find((item) =>
      attempt !== undefined ? item.attempt.id === attempt : sameModel(item.attempt.assignment.model, identity));
    const label = match?.attempt.account_label ?? report.account_labels?.find((l) =>
      l.provider === identity.provider && l.account === identity.account && l.product === identity.product)?.label;
    if (!label) return null;
    const seen = new Set([
      ...report.attempts.map((a) => a.attempt.assignment.model).filter((m) => m.provider === identity.provider).map((m) => m.account),
      ...(report.account_labels ?? []).filter((l) => l.provider === identity.provider).map((l) => l.account),
    ]);
    const clients = (this.s.home?.clients ?? []).filter((c) => providers.usage(c.provider) === identity.provider && c.account != null);
    return seen.size > 1 || clients.length > 1 ? label : null;
  }

  // ---- Quitting -----------------------------------------------------------------

  // Let an admitted change finish its response and any chained saves before
  // freezing admission; cancelling Quit must not lose their callbacks. Then
  // freeze admission before the authoritative read, so a new Run cannot be
  // queued behind an empty snapshot but ahead of shutdown.
  async checkShutdown(): Promise<ShutdownStatus> {
    while (this.s.busy) await new Promise((done) => setTimeout(done, 100));
    this.set({ closing: true });
    if (this.refreshTimer !== null) clearTimeout(this.refreshTimer);
    this.refreshTimer = null;
    this.refreshDeadline = null;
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
    this.set({ closing: true, connected: false });
    this.generation++;
    if (this.creationRetry !== null) clearTimeout(this.creationRetry);
    if (this.refreshTimer !== null) clearTimeout(this.refreshTimer);
    this.refreshTimer = null;
    this.refreshDeadline = null;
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
  | { kind: "run" } | { kind: "resume" } | { kind: "cancel" } | { kind: "recover" } | { kind: "reconcileWorkspace" }
  | { kind: "respond"; accept: boolean }
  // A platform choice, echoed as the host gave it, with the user's words on a decline.
  | { kind: "respondNative"; response: JSONValue; instructions?: string }
  | { kind: "stopRole"; attempt: number }
  | { kind: "respondElicitation"; decision: ElicitationDecision; content?: JSONValue | null }
  | { kind: "answerLimit"; choice: LimitChoice }
  | { kind: "approveTeam"; team: TeamApproval };

// An answer being written to a platform's question: kept in memory for this
// pending request, including across navigation, and never saved.
export type FieldValue =
  | { kind: "text"; text: string } | { kind: "flag"; flag: boolean } | { kind: "choice"; value: string }
  | { kind: "choices"; values: readonly string[] };
export class ElicitationDraft {
  values = new Map<string, FieldValue>();
  opened = false;
  constructor(readonly request: number, readonly detail: string) {}
}

export function creationActive(creation: TaskCreation): boolean {
  return ["preparing", "creating", "stopping"].includes(creation.state);
}
// A connection check still under way; only connected, failed and cancelled end it.
export function connectionRunning(connection: CLIConnectionProgress | null | undefined): boolean {
  return connection != null && !["connected", "failed", "cancelled"].includes(connection.stage);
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
export function restoreText(status: WorkspaceRestoreStatus): string {
  const point = `before ${status.role}'s call`;
  const calls = status.later_calls === 0 ? ""
    : ` · ${status.later_calls} later ${status.later_calls === 1 ? "call" : "calls"} also rewound`;
  if (restoreFailed(status)) return `Rewind ${point} unfinished`;
  if (status.checkpoint.workspace_snapshot?.phase === "undo") return `Rewind ${point} undone`;
  return `Files rewound ${point}${calls}`;
}
function observedMS(usage: ProviderUsage | undefined): number | null {
  if (!usage || usage.windows.length === 0) return null;
  return Math.max(...usage.windows.map((w) => w.observed_ms));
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
type Member = ExecutionSnapshot["config"]["roles"][number];
function memberModel(snapshot: ExecutionSnapshot, member: Member): ModelIdentity | null {
  const config = snapshot.config;
  const preference = config.runtime_models?.[member.id]?.model ?? member.execution?.model ?? config.preferences?.model;
  return preference?.mode === "fixed" ? preference.value : null;
}
function memberEffort(snapshot: ExecutionSnapshot, member: Member): Effort | null {
  if (member.effort_requires_selection) return null;
  const config = snapshot.config;
  const preference = config.runtime_models?.[member.id]?.effort ?? member.execution?.effort ?? config.preferences?.effort;
  return preference?.mode === "fixed" ? preference.value : null;
}
export function bindingsOf(team: ExecutionSnapshot): RoleBinding[] {
  return team.config.roles.flatMap((member) => (member.definition ? [{ role: member.definition, required: member.required }] : []));
}

export function message(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}
