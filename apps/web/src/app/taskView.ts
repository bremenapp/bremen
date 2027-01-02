// One task shown in a pane of the window: its view in the core, its thread,
// panel and draft, and the requests that act on it. Split view shows two, each
// reading and acting on its own task; the app model owns the panes. Task
// screens take a TaskView instead of the app model, and a pane that shows
// another task gets a new one.
import { hasOpenOrMergedPR } from "./text";
import { roleMember } from "./teamRoles";
import type { QueueEdit, Receipt, RewindDraft } from "./drafts";
import { RefreshRead, RefreshTimer } from "./refresh";
import { activeSheet, answerFormat } from "./sheet";
import { citedCalls } from "./callLinks";
import { fly } from "./flight";
import { call, NativeFailure } from "../native/host";
import { actions, requests, type NativeRequest, type TaskAction } from "../native/requests";
import type {
  ControlSnapshot, Effort, ModelIdentity, QuestionOption, RoleSymbol, StorageStatus,
  BlockingProblem, TaskPlanData, TaskServersReply, TaskUsageReport, TaskViewReply, ThreadBatch, WorkspaceChanges, WorkspaceLocation,
  MergeOutcome, MergePlan, PullRequestPlan, ResultChecks, WorkspaceRestoreStatus,
} from "../native/types";
import { messageLimitError, sameModel } from "./format";
import {
  message, restoreAction, restoreFailed, rewindReasonMessage, showFailure,
  canEditQueued, type AppModel, type QueuedMessage, type TaskActionName, type TaskAttachment, type TaskCrew,
} from "./model";
import { providers } from "./usage";
import { browsers } from "./browser";
import { closePaneRole, newPanel, showPaneRole, showPaneTab, type Panel, type PanelState } from "./pane";
import { sameJSON, Store } from "./store";
import { appliedRewind, FOLLOWING, ThreadStore, type ReadingPlace } from "./thread";

export interface TaskState {
  // The task view in the core is open and current.
  readonly connected: boolean;
  // A request of this pane runs; one runs at a time per pane.
  readonly busy: boolean;
  // This task's latest failure, shown under its own conversation.
  readonly error: string | null;
  // The error is about folder access, which System Settings grants.
  readonly errorOpensSettings: boolean;
  readonly control: ControlSnapshot | null;
  readonly report: TaskUsageReport | null;
  // Bumped when a poll or trim changes the shown items, when a history page
  // arrives and when the thread is replaced.
  readonly threadVersion: number;
  readonly historyLoading: boolean;
  readonly rewindDraft: RewindDraft | null;
  readonly queueEdit: QueueEdit | null;
  readonly queued: readonly QueuedMessage[];
  // Where the task works and what it changed. Changes reload only when a
  // chapter ends or the task opens, not on every poll.
  readonly workspace: WorkspaceLocation | null;
  readonly workspaceRestore: WorkspaceRestoreStatus | null;
  // Turns whose first run saved no start snapshot, by that run: found when the
  // user asked to rewind one, so its button is not offered again.
  readonly snapshotless: readonly number[];
  // Problems Review calls found, oldest first; the same array while unchanged.
  readonly blockingProblems: readonly BlockingProblem[];
  readonly changes: WorkspaceChanges | null;
  // Why the latest read of the changes failed; the last list stays on screen.
  readonly changesError: string | null;
  // The task's crew and Lead model.
  readonly taskCrew: TaskCrew | null;
  // The role whose model chip ⌘K asked the Team tab to open.
  readonly roleChip: string | null;
  readonly taskPlan: TaskPlanData | null;
  readonly draft: string;
  readonly attachments: readonly TaskAttachment[];
  // The role tab's own box: text only, restored for this call.
  readonly roleDraft: string;
  readonly roleDraftEntries: readonly string[];
  // A retry carries the original id, queue choice and question revision.
  readonly outgoing: readonly Receipt[];
  readonly servers: TaskServersReply["servers"];
  // Local approval state. A job ID bridges the wait for Home's first report.
  readonly pullRequest: PullRequestPlan | { merge: number; plan: PullRequestPlan } | "merging" | "reading" | "retry" | "submitting" | number | null;
  // What Merge into main would bring, read when a run ends, and where the
  // last merge stopped. Null while the task works or has nothing to merge.
  readonly gitError: { sync: boolean; text: string } | null;
  readonly merge: { readonly plan: MergePlan; readonly stop: MergeOutcome | null } | null;
  // The result card's test and review rows; null while the task works.
  readonly resultChecks: ResultChecks | null;
}

let views = 0;
// Product decision: Changes still being written while no run is going are
// read again after a second.
const CHANGES_UPDATING_MS = 1000;

export class TaskView {
  // Each view is a new screen, even of the same task opened again.
  readonly serial = ++views;
  readonly store: Store<TaskState>;
  readonly panel: Panel;
  thread = new ThreadStore();
  restoringFiles = false;
  rewindFailure: { attempt: number; role: string; message: string; undo: number | null } | null = null;

  private taskRefresh = new RefreshRead();
  private changesRefresh = new RefreshRead();
  private executionRefresh = new RefreshRead();
  private planRefresh = new RefreshRead();
  private planVisible = false;
  private refreshTimer = new RefreshTimer();
  // Bumped when the view is reopened, detached or closed: replies to older
  // requests no longer apply.
  private generation = 0;
  private closed = false;
  private reportRevision: number | null = null;
  private changesKey: string | null = null;
  // Set while a reattach after the window showed again is on its way.
  private reshown = false;
  // The team copy the execution snapshot was read for; a team change reads it again.
  private executionLoaded: string | null = null;
  private executionVersion = 0;
  private rewindFailureCheckpoint: number | null = null;
  // Counts thread updates, so a move that waits for its first frame never
  // publishes over a newer update.
  private flights = 0;
  // Both the call lookup and the thread window belong to the last panel selection.
  private panelSelection = 0;
  // A call to open in the role tab once the thread first loads (openCall).
  private callOnOpen: (() => void) | null = null;
  // The last team proposal the Lead dealt in this pane, so hiding and showing
  // the sheet does not deal it again.
  dealtProposal: number | null = null;
  // While an approved Auto team's tiles fall into this pane's who chip, the
  // fall; the chip names the team only once it lands.
  teamLanding: Promise<void> | null = null;
  // Where the reader is in the Lead conversation, as the thread reads it, and
  // the place to go back to when a cited call replaced its items.
  readPlace: () => ReadingPlace = () => FOLLOWING;

  // While Changes is filtered the shortcuts open the same call as a row click.
  stepRoleFile?: (step: 1 | -1) => void;

  constructor(readonly app: AppModel, readonly id: number, panel?: PanelState) {
    this.panel = newPanel(panel, app.terminalShown(id));
    let previous = this.panel.state;
    this.panel.subscribe(() => {
      const next = this.panel.state;
      // The terminal can stay alongside a role. A new panel destination
      // supersedes both a pending call lookup and its thread page.
      if (next.open !== previous.open || next.tab !== previous.tab || next.file !== previous.file
        || next.browser !== previous.browser || next.reviewList !== previous.reviewList) {
        this.selectPanel();
      }
      previous = next;
      if (next.terminal) app.rememberTerminal(id);
    });
    this.store = new Store<TaskState>({
      connected: false, busy: false, error: null, errorOpensSettings: false, control: null, report: null, threadVersion: 0, historyLoading: false, rewindDraft: app.drafts.rewind(id), queueEdit: app.drafts.queueEdit(id), queued: [],
      workspace: null, workspaceRestore: null, snapshotless: [], blockingProblems: [], changes: null, changesError: null, taskCrew: null, roleChip: null, taskPlan: null,
      draft: app.drafts.text(id), attachments: app.drafts.attachments(id), roleDraft: "", roleDraftEntries: app.drafts.roleEntries(id), outgoing: app.drafts.outgoing(id), servers: [], pullRequest: null, gitError: null, merge: null, resultChecks: null,
    });
  }
  private get s(): TaskState {
    return this.store.state;
  }
  private set(patch: Partial<TaskState>): void {
    this.store.set(patch);
  }
  // The app is open and shows its window; a closed pane reads nothing.
  private get live(): boolean {
    const app = this.app.store.state;
    return !this.closed && app.opened && app.visible && !app.closing;
  }

  // ---- Derived values ------------------------------------------------------

  canAct(state = this.s): boolean {
    return state.connected && !state.busy && this.app.canAct();
  }
  // Why a control that needs canAct is off, for its tip (E82).
  whyNot(state = this.s): string | undefined {
    if (!state.connected) return "Reconnecting to the task";
    if (state.busy) return "Saving the last change";
    return this.app.whyNot();
  }
  // A finished task that changed files ends on the file card.
  showsChangedFiles(state = this.s): boolean {
    return state.control?.running === false && this.app.taskRow(this.id)?.status?.kind === "done"
      && (state.changes?.files.length ?? 0) > 0;
  }
  // A Lead reply without choices also waits for the user, in the composer.
  waitsForUser(state = this.s): boolean {
    return this.asksInSheet(state) || (state.control?.question ?? "").trim() !== "";
  }
  questionInSheet(state = this.s): boolean {
    const kind = activeSheet(state.control)?.kind;
    return kind === "question" || kind === "team";
  }
  asksInSheet(state = this.s): boolean {
    return activeSheet(state.control) !== null;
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
    const member = roleMember(this.s.taskCrew, id);
    if (member) return { name: member.name, symbol: member.symbol };
    for (const entry of this.thread.entries.values()) {
      const role = entry.render.role;
      if (role && role.id === id) return { name: role.name ?? id, symbol: role.symbol ?? null };
    }
    return { name: id, symbol: null };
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
  canRestoreFiles(state = this.s): boolean {
    return this.canAct(state) && !this.restoringFiles && state.control?.running === false && state.control.recovery === null
      && state.workspace?.mode === "git_worktree" && state.workspace.retired !== true;
  }
  // The work folder while it still exists on disk; a retired checkout has only its record.
  openWorkspacePath(state = this.s): string | null {
    return state.workspace?.retired === true ? null : state.workspace?.path ?? null;
  }
  // Account names saved with the task, shown once the provider has several.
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
    const clients = (this.app.store.state.home?.clients ?? [])
      .filter((c) => providers.usage(c.provider) === identity.provider && c.account != null);
    return seen.size > 1 || clients.length > 1 ? label : null;
  }

  // ---- Opening, closing and the refresh schedule -----------------------------

  // Opens the task's view in the core, beside the other pane's. Only a new
  // view opens; one shown again reattaches instead (reattach).
  open(prepare = false): void {
    if (this.closed || this.s.busy) return;
    const epoch = ++this.generation;
    this.set({ busy: true });
    const order = this.app.beginRead();
    const request = prepare ? requests.prepareTask(this.id) : requests.openTask(this.id);
    call(request).then(
      (value) => {
        this.finished();
        if (this.generation !== epoch || !this.live) return;
        this.applyView(value, order);
      },
      (error) => {
        this.finished();
        if (this.generation !== epoch || !this.live) return;
        this.failed(error);
        this.taskRefresh.finish(false);
      },
    ).finally(() => this.scheduleRefresh());
  }
  // A request of this pane ended.
  private finished(): void {
    this.set({ busy: false });
  }
  // Creation, retry and handoff all return a fresh view, not a thread delta.
  adopt(view: TaskViewReply): void {
    this.generation++;
    this.reading = false;
    this.set({ historyLoading: false });
    this.changesKey = null;
    this.applyView(view, this.app.beginRead(), true);
  }
  // The window hid: the core drops every view, so this one reattaches when shown.
  // A page on its way no longer applies, so the history spinner goes with it.
  detach(): void {
    this.generation++;
    this.reading = false;
    this.taskRefresh.needed = false;
    this.set({ connected: false, historyLoading: false, pullRequest: null });
  }
  // The window shows again: the view reattaches and the thread catches up from
  // its last revision instead of opening anew. Reads that backed off before
  // the window hid start over, and the files are compared again, since they
  // may have changed outside the app meanwhile.
  reattach(): void {
    this.reshown = true;
    this.resetReads();
    this.changesKey = null;
    this.changesRefresh.needed = true;
    this.requestRefresh();
    this.poll();
  }
  private resetReads(): void {
    for (const read of [this.taskRefresh, this.changesRefresh, this.executionRefresh, this.planRefresh]) read.resetRetry();
  }
  // The pane closed or shows another task. Its draft stays with the task.
  close(): void {
    this.detach();
    this.closed = true;
    this.refreshTimer.stop();
  }
  requestRefresh(): void {
    if (!this.live) return;
    this.taskRefresh.needed = true;
    this.scheduleRefresh();
  }
  scheduleRefresh(): void {
    if (!this.live || this.s.busy) return;
    const reads = [this.taskRefresh];
    if (this.s.connected && this.s.control) {
      reads.push(this.changesRefresh, this.executionRefresh);
      if (this.planVisible) reads.push(this.planRefresh);
    }
    // At most one outstanding read of each kind. Failed reads back off independently.
    this.refreshTimer.schedule(RefreshTimer.due(reads), () => {
      if (!this.live || this.s.busy) return;
      if (this.taskRefresh.ready) this.poll();
      const control = this.s.control;
      if (this.s.connected && control) {
        if (this.changesRefresh.ready) this.loadChanges(control.session);
        if (this.executionRefresh.ready) this.loadExecution(control.session);
        if (this.planVisible && this.planRefresh.ready) this.loadPlan();
      }
      this.scheduleRefresh();
    });
  }

  private applyState(value: ControlSnapshot, storage: StorageStatus, order: number): void {
    this.applyControl(value);
    this.set({ connected: true });
    this.app.applyStorage(storage, order);
  }
  // Every control snapshot the core returns, from a read or an action, passes
  // here, so a run that ends is seen whichever reply says so first. An
  // unchanged snapshot keeps the shown one and wakes no screen.
  private applyControl(value: ControlSnapshot): void {
    const previous = this.s.control;
    // The Lead's own last edits may not open a new chapter, so a run that ends
    // reads its changes once more for the finished-task card, at once.
    if (previous?.running === true && !value.running) {
      this.changesKey = null;
      this.changesRefresh.needed = true;
      this.changesRefresh.resetRetry();
    }
    if (previous?.workflow_revision !== value.workflow_revision && this.planVisible) {
      this.planRefresh.needed = true;
      this.scheduleRefresh();
    }
    // A new team copy (approved, handed over, or changed elsewhere) means the who chip reads it again.
    if (previous && (previous.crew.id !== value.crew.id || previous.crew.revision !== value.crew.revision)) {
      this.executionRefresh.needed = true;
    }
    if (!sameJSON(previous, value)) this.set({ control: value });
    if (value.undelivered_request != null && (previous?.session !== value.session ||
        previous.undelivered_request !== value.undelivered_request)) {
      this.set({ error: "The CLI closed before it received your answer. Bremen won’t resend it.", errorOpensSettings: false });
    }
    this.app.drafts.dropStaleSheet(this.id, value);
  }
  private applyReport(value: TaskUsageReport | null, revision: number | null | undefined): void {
    if (value) this.set({ report: value });
    this.reportRevision = revision ?? null;
  }
  // `fresh`: the batch replaces the loaded items, as for an opened task.
  private applyThread(batch: ThreadBatch, fresh = false): void {
    const next = batch.queued.map((q) => ({
      expectedText: q.expected_text ?? q.text ?? "", files: q.files ?? [],
      id: q.message_id, text: q.text ?? "", editable: q.editable === true, to: q.to_attempt ?? null,
      held: q.held === true,
    }));
    const same = next.length === this.s.queued.length && next.every((q, i) => {
      const old = this.s.queued[i]!;
      return q.id === old.id && q.expectedText === old.expectedText && q.editable === old.editable && q.to === old.to
        && q.held === old.held;
    });
    // A delivered message moves from the queue into the thread.
    const delivered = this.thread.items.length > 0 && this.s.queued.length > 0
      && !next.some((q) => q.id === this.s.queued[0]!.id);
    const before = this.thread.version;
    this.thread.apply(batch, fresh || !this.thread.opened ? "open" : "changes");
    const call = this.callOnOpen;
    this.callOnOpen = null;
    call?.();
    // An unchanged poll wakes no screen.
    const publish = () => this.set({
      queued: same ? this.s.queued : next,
      threadVersion: this.thread.version === before ? this.s.threadVersion : this.s.threadVersion + 1,
    });
    const flight = ++this.flights;
    if (delivered) fly(publish, () => flight === this.flights);
    else publish();
  }
  private currentChangesKey(): string {
    return `${this.id}-${this.thread.changesRevision}`;
  }
  retryChanges(): void {
    if (!this.s.changesError || this.changesRefresh.inFlight) return;
    this.changesRefresh.resetRetry();
    this.changesRefresh.needed = true;
    this.scheduleRefresh();
  }
  private loadChanges(session: string): void {
    const key = this.currentChangesKey();
    if (this.changesKey === key) {
      this.changesRefresh.needed = false;
      return;
    }
    this.changesRefresh.needed = true;
    if (!this.changesRefresh.ready || !this.live) {
      this.scheduleRefresh();
      return;
    }
    this.changesRefresh.begin();
    if (this.s.control?.running === false) this.loadGitStatus(session, true);
    const epoch = this.generation;
    call(requests.diff(this.id, session)).then(
      (value) => {
        if (!this.acceptRead(this.changesRefresh, epoch)) return;
        // While a role writes, the comparison is not ready. That is no
        // failure, and the last files stay. Each such read compares the whole
        // work folder and throws the result away, so under a run the key
        // counts as read until the next call or command ends or the run ends
        // (both clear it); with no run the core sends no notice, so it runs
        // again after a fixed wait.
        if (value.updating === true) {
          if (this.s.control?.running === true) {
            this.changesKey = key;
            this.changesRefresh.finish(true);
          } else {
            this.changesRefresh.again(CHANGES_UPDATING_MS);
          }
          return;
        }
        this.changesRefresh.finish(true);
        if (key !== this.currentChangesKey()) {
          this.changesRefresh.needed = true;
          return;
        }
        this.changesKey = key;
        const checks = this.s.resultChecks;
        const reread = !!checks?.tests.length && (checks.latest_edit_ms ?? null) !== (value.latest_edit_ms ?? null);
        if (reread) this.taskRefresh.needed = true;
        this.set({ changes: value, changesError: null, resultChecks: reread ? null : checks });
      },
      (error) => {
        if (!this.acceptRead(this.changesRefresh, epoch)) return;
        this.changesRefresh.finish(false);
        if (key === this.currentChangesKey()) this.set({ changesError: message(error) });
        else this.changesRefresh.needed = true;
      },
    ).finally(() => this.scheduleRefresh());
  }
  // A read from a previous connection must be retried, even if it succeeded.
  private acceptRead(read: RefreshRead, epoch: number): boolean {
    if (this.generation === epoch && this.live) return true;
    read.inFlight = false;
    read.needed = true;
    return false;
  }
  private executionKey(): string {
    // A team switch or a model changed for this task changes the roles'
    // models without a new pinned crew.
    const control = this.s.control;
    return `${this.executionVersion}:${control?.crew.id}:${control?.crew.revision}:${control?.team?.id}:${control?.team?.revision}:${control?.model_change}`;
  }
  private loadExecution(session: string): void {
    const key = this.executionKey();
    if (this.executionLoaded === key) {
      this.executionRefresh.needed = false;
      return;
    }
    this.executionRefresh.needed = true;
    if (!this.executionRefresh.ready || !this.live) {
      this.scheduleRefresh();
      return;
    }
    this.executionRefresh.begin();
    const epoch = this.generation;
    call(requests.taskExecution(this.id, session)).then(
      (snapshot) => {
        if (!this.acceptRead(this.executionRefresh, epoch)) return;
        this.executionRefresh.finish(true);
        if (key !== this.executionKey()) {
          this.executionRefresh.needed = true;
          return;
        }
        this.executionLoaded = key;
        const { reference, name, changed, saved_as, members } = snapshot;
        this.set({
          taskCrew: {
            reference, name, changed,
            savedAs: saved_as ? { teamId: saved_as.team_id, name: saved_as.name } : null,
            members: members.map(({ source, ...role }) => ({
              ...role, scope: source === "task" ? "this task" : source,
            })),
          },
        });
      },
      () => {
        if (!this.acceptRead(this.executionRefresh, epoch)) return;
        this.executionRefresh.finish(false);
      },
    ).finally(() => this.scheduleRefresh());
  }
  private applyView(value: TaskViewReply, order: number, fresh = false): void {
    this.applyState(value.control, value.storage, order);
    this.applyReport(value.report, value.report_revision);
    this.applyThread(value.thread, fresh);
    this.loadExecution(value.control.session);
    // Unchanged snapshots keep the shown ones, so an idle poll wakes no screen.
    // Fixing, rewinding and undoing a fix change the fixing review id.
    const restore = value.workspace_restore ?? null;
    const key = (list: readonly BlockingProblem[]) => list.map((p) => `${p.id}:${p.fixed_in ?? ""}`).join();
    this.set({
      workspace: sameJSON(this.s.workspace, value.workspace) ? this.s.workspace : value.workspace,
      workspaceRestore: sameJSON(this.s.workspaceRestore, restore) ? this.s.workspaceRestore : restore,
      blockingProblems: key(value.blocking_problems) === key(this.s.blockingProblems) ? this.s.blockingProblems : value.blocking_problems,
      resultChecks: sameJSON(this.s.resultChecks, value.result_checks ?? null) ? this.s.resultChecks : value.result_checks ?? null,
    });
    // Keep recovery actions unavailable until the post-action read has told us
    // whether a backup was saved, including after a failed native action.
    if (!this.s.busy) this.restoringFiles = false;
    const saved = value.workspace_restore;
    if (saved && (restoreFailed(saved) || saved.checkpoint.id !== this.rewindFailureCheckpoint)) this.rewindFailure = null;
    this.loadChanges(value.control.session);
  }
  failed(error: unknown, formError?: (message: string) => void): void {
    const failure = showFailure(error, (patch) => this.set(patch), formError);
    // A reply that is not the view's own: the view reattaches.
    if (failure.detail.invalidResponse) {
      this.set({ connected: false });
      this.requestRefresh();
    }
  }
  dismissError(): void {
    this.set({ error: null, errorOpensSettings: false });
  }
  poll(): void {
    if (!this.live || this.s.busy || this.taskRefresh.inFlight) return;
    const control = this.s.control;
    // Reattach only the view. Never replay execution, preparation or approvals.
    const reconnect = !this.s.connected || !control;
    const request = reconnect ? requests.openTask(this.id)
      : requests.poll(this.id, control.session, this.thread.headRevision, this.reportRevision ?? undefined);
    const epoch = this.generation;
    this.taskRefresh.begin();
    const order = this.app.beginRead();
    call(request).then(
      (value) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.live) return;
        this.taskRefresh.finish(true);
        if (!reconnect) return this.applyView(value, order);
        // A reader away from the end keeps their items and catches up from
        // the last applied revision. After the window was hidden, one
        // following the end takes the latest items as an opened task does, so
        // a long absence does not pour every change in; folds stay with their items.
        const reshown = this.reshown;
        this.reshown = false;
        const place = this.readPlace();
        if (this.thread.opened && !(reshown && place.following && !this.thread.hasLater)) {
          this.applyState(value.control, value.storage, order);
          this.applyReport(value.report, value.report_revision);
          this.taskRefresh.needed = true;
        } else {
          this.applyView(value, order, true);
        }
      },
      (error) => {
        this.taskRefresh.inFlight = false;
        if (this.generation !== epoch || !this.live) return;
        this.taskRefresh.finish(false);
        this.set({ connected: false });
        this.failed(error);
      },
    ).finally(() => this.scheduleRefresh());
  }
  // The reader is back at the end: the rows they read back through leave, as
  // in a newly opened task. Not while a page is on its way: it would join
  // above a gap.
  keepLatest(count = 40): void {
    if (this.s.historyLoading || !this.thread.keepLatest(count)) return;
    this.set({ threadVersion: this.s.threadVersion + 1 });
  }
  // Earlier history joins the top of the thread as the user scrolls up to it.
  // A read, so it runs beside other requests instead of waiting for them.
  earlier(count = 40): void {
    const before = this.thread.firstOrdinal;
    if (!this.live || !this.thread.opened || this.s.historyLoading || !this.thread.hasEarlier || before === undefined) return;
    this.set({ historyLoading: true });
    void this.page(requests.threadEarlier(this.id, before, count), "earlier");
  }
  // A window opened away from the end grows downward as the reader scrolls there.
  later(count = 40): void {
    const after = this.thread.lastOrdinal;
    if (!this.live || this.reading || !this.thread.hasLater || after === undefined) return;
    void this.page(requests.threadLater(this.id, after, count), "later");
  }
  // Loads the items around an ordinal in place of the loaded ones, for a find
  // match or message far from them. Resolves once they are in the thread.
  around(ordinal: number, count = 40, current?: () => boolean): Promise<boolean> {
    if (!this.live || !this.thread.opened) return Promise.resolve(false);
    return this.page(requests.threadAround(this.id, ordinal, count), "window", false, current);
  }
  // The thread entry of a role call the Lead cites, loading the items around
  // it first when it is not loaded. Null when the id names no role call of
  // this task, or when the task changed while the call was on its way; then
  // the Lead conversation goes back to the place read before the items changed.
  callEntry(attempt: number): Promise<string | null> {
    const loaded = citedCalls(this.thread.items).get(attempt);
    if (loaded) return Promise.resolve(loaded.entry);
    if (!this.live || !this.thread.opened) return Promise.resolve(null);
    const epoch = this.generation;
    const place = this.readPlace();
    const selection = this.panelSelection;
    const current = () => this.generation === epoch && this.live && selection === this.panelSelection;
    return call(requests.threadCall(this.id, attempt)).then(
      ({ ordinal }) => ordinal === null || !current() ? false
        : this.around(ordinal, undefined, current),
      (error) => {
        if (current()) this.failed(error);
        return false;
      },
    ).then((shown) => {
      if (!shown || !current()) return null;
      const entry = citedCalls(this.thread.items).get(attempt)?.entry ?? null;
      if (entry === null) this.restorePlace(place);
      return entry;
    });
  }
  private selectPanel(): number {
    this.callOnOpen = null;
    return ++this.panelSelection;
  }
  // A role call by its attempt, as a sidebar line under the task names it: its
  // tab opens once the call is found, after the thread's first items load.
  openCall(attempt: number, unavailable?: () => void): void {
    if (!this.thread.opened) {
      this.callOnOpen = () => this.openCall(attempt, unavailable);
      return;
    }
    const selection = this.selectPanel();
    const epoch = this.generation;
    void this.callEntry(attempt).then((entry) => {
      if (!this.live || epoch !== this.generation || selection !== this.panelSelection) return;
      if (entry !== null) this.openRole(entry);
      else unavailable?.();
    });
  }
  // A role conversation, by its thread entry, opens as the panel's role tab.
  // The tab's box is for one call: text typed for another does not carry over.
  openRole(entry: string): void {
    this.selectPanel();
    if (this.panel.state.role !== entry) this.set({ roleDraft: this.app.drafts.role(this.id, entry) });
    showPaneRole(this.panel, entry);
  }
  // Persisted branch keys are branch-<attempt_id> (TrunkItem in the core).
  // For an unloaded page, use the same task-scoped lookup as a citation.
  openRoleDraft(entry: string, unavailable?: () => void): void {
    if (!this.s.roleDraftEntries.includes(entry)) return;
    if (this.thread.items.some(item => item.id === entry && "branch" in item.value)) return this.openRole(entry);
    const match = /^branch-(\d+)$/.exec(entry);
    if (match && Number.isSafeInteger(Number(match[1]))) this.openCall(Number(match[1]), unavailable);
    else unavailable?.();
  }
  // Closing it leaves the Lead conversation where the reader has it.
  closeRole(): void {
    this.selectPanel();
    closePaneRole(this.panel);
  }
  // The Lead conversation shows a place again, loading its items when they left.
  private restorePlace(place: ReadingPlace): void {
    if (place.following) return void this.latest();
    const put = () => {
      this.thread.returnTo = place;
      this.set({ threadVersion: this.s.threadVersion + 1 });
    };
    if (this.thread.entries.has(place.id)) put();
    else void this.around(place.ordinal).then((loaded) => { if (loaded) put(); });
  }
  // Back from a window away from the end: the latest items again.
  latest(count = 40): Promise<boolean> {
    if (!this.live) return Promise.resolve(false);
    if (!this.thread.hasLater) {
      // A find may still be loading an older window. Stay at the end without rereading it.
      this.windowsAsked++;
      this.thread.toLatest = true;
      this.set({ threadVersion: this.s.threadVersion + 1 });
      return Promise.resolve(false);
    }
    return this.page(requests.threadEarlier(this.id, null, count), "window", true);
  }
  // A window replaces the items an earlier or later page would join, so a
  // page asked for before a window lands no longer applies; nor does a window
  // asked for before the latest one.
  private reading = false;
  private windowsAsked = 0;
  private windowsShown = 0;
  private page(request: NativeRequest<ThreadBatch>, delivery: "earlier" | "later" | "window", toLatest = false, current?: () => boolean): Promise<boolean> {
    const epoch = this.generation;
    const asked = delivery === "window" ? ++this.windowsAsked : this.windowsAsked;
    const shown = this.windowsShown;
    if (delivery === "later") this.reading = true;
    const relevant = () => this.live && this.generation === epoch
      && (!current || current())
      && (delivery === "window" ? this.windowsAsked === asked : this.windowsShown === shown);
    return call(request).then(
      (page) => {
        if (!relevant()) return false;
        // A replacement window owns both paging directions. Late replies
        // must not clear its loading state or report errors in it.
        if (delivery === "window") this.windowsShown++;
        if (delivery !== "earlier") this.reading = false;
        this.thread.apply(page, delivery);
        if (toLatest) this.thread.toLatest = true;
        this.set({ historyLoading: delivery === "later" && this.s.historyLoading, threadVersion: this.s.threadVersion + 1 });
        return true;
      },
      (error) => {
        if (!relevant()) return false;
        if (delivery === "later") this.reading = false;
        if (delivery === "earlier") this.set({ historyLoading: false });
        this.failed(error);
        return false;
      },
    );
  }

  // ---- Actions -------------------------------------------------------------

  // Runs a state-changing request for this task; one runs at a time per pane,
  // and quitting waits for it.
  private submit<Reply>(
    request: NativeRequest<Reply>, options: { onSaved?: () => void; onFailure?: () => void; formError?: (m: string) => void },
    success: (value: Reply) => void,
  ): void {
    if (this.s.busy || !this.live) return;
    this.set({ busy: true, error: null, errorOpensSettings: false });
    const epoch = this.generation;
    call(request).then(
      (value) => {
        this.finished();
        options.onSaved?.();
        if (this.generation === epoch && this.live) success(value);
      },
      (error) => {
        this.finished();
        if (this.generation !== epoch || !this.live) return;
        this.failed(error, options.formError);
        options.onFailure?.();
      },
    ).finally(() => this.scheduleRefresh());
  }

  // Action replies carry control only. Read the thread delta immediately,
  // or keep one pending read if a poll started before this action finished.
  private afterAction(control: ControlSnapshot, home: boolean): void {
    this.applyControl(control);
    this.refreshAfterAction(home);
  }
  private refreshAfterAction(home: boolean): void {
    this.taskRefresh.needed = true;
    this.poll();
    if (home) this.app.refreshHome();
  }

  action(name: TaskActionName): void {
    const control = this.s.control;
    if (!this.canAct() || !control) return;
    const base = { session: control.session, revision: control.revision };
    const workflow = { ...base, workflow: control.workflow_revision };
    let action: TaskAction;
    switch (name.kind) {
      case "run": action = actions.run(workflow); break;
      case "resume": action = actions.resume({ ...workflow, handBack: name.handBack }); break;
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
        if (!control.pending || !answerFormat(control.pending.kind)) return;
        action = actions.respondElicitation({
          ...base, request: control.pending.id, decision: name.decision,
          content: name.decision === "accept" ? (name.content ?? undefined) : undefined,
        });
        break;
      case "answerLimit":
        if (!control.limit_question) return;
        action = actions.answerLimit({ ...workflow, choice: name.choice, sameCause: name.sameCause });
        break;
      case "approveTeam":
        if (!control.team_proposal) return;
        action = actions.approveTeam({ ...workflow, team: name.team });
        break;
      case "continueOnModels": action = actions.continueOnModels({ ...workflow, models: name.models }); break;
    }
    this.submit(requests.action(this.id, action), {}, (value) => this.afterAction(value.control, true));
  }
  syncDraft(): void {
    const drafts = this.app.drafts;
    const entry = this.panel.state.role;
    this.set({
      roleDraft: entry === null ? "" : drafts.role(this.id, entry),
      roleDraftEntries: drafts.roleEntries(this.id),
      rewindDraft: drafts.rewind(this.id), queueEdit: drafts.queueEdit(this.id), outgoing: drafts.outgoing(this.id),
      draft: drafts.text(this.id), attachments: drafts.attachments(this.id),
    });
  }
  // expected_text makes the core refuse a change to text that moved on meanwhile.
  editQueued(item: QueuedMessage | null, text = item?.text ?? ""): void {
    this.app.drafts.editQueued(this.id, item && { id: item.id, expectedText: item.expectedText, text });
  }
  queuedLimit(item: QueuedMessage, text: string): string | null {
    return messageLimitError(text + item.expectedText.slice(item.text.length), this.s.control?.message_limit_bytes);
  }
  saveQueued(): void {
    const { control, queueEdit, queued } = this.s;
    if (!control || !queueEdit || !this.canAct()) return;
    const { text } = queueEdit;
    const item = queued.find(q => canEditQueued(queueEdit, q));
    if (!item || (!item.files.length && !text.trim())) return;
    if (text === item.text) return this.editQueued(null);
    if (this.queuedLimit(item, text)) return;
    this.submit(requests.action(this.id, actions.editPendingMessage({
      session: control.session, id: item.id, expectedText: item.expectedText, text,
    })), { onSaved: () => {
      if (this.app.drafts.queueEdit(this.id) === queueEdit) this.editQueued(null);
      const pane = this.app.pane(this.id);
      if (pane !== this) pane?.requestRefresh();
    } }, (value) => this.afterAction(value.control, false));
  }
  // A queued message goes now, as ⌥↩ sends: the Lead reads it at its next safe point.
  sendQueuedNow(item: QueuedMessage): void {
    const control = this.s.control;
    if (!control || !item.held) return;
    this.submit(requests.action(this.id, actions.sendQueuedNow({
      session: control.session, id: item.id, expectedText: item.expectedText,
    })), {}, (value) => this.afterAction(value.control, false));
  }
  deleteQueued(item: QueuedMessage): void {
    const control = this.s.control;
    if (!control || !item.editable) return;
    this.submit(requests.action(this.id, actions.deletePendingMessage({
      session: control.session, id: item.id, expectedText: item.expectedText,
    })), {}, (value) => this.afterAction(value.control, false));
  }
  canRestoreMessage(): boolean {
    return !this.s.draft && !this.s.attachments.length && !this.app.store.state.importing.includes(this.id)
      && this.app.pane(this.id) === this;
  }
  restoreRejected(delivery: string): boolean {
    return this.canRestoreMessage() && this.app.drafts.restoreRejected(this.id, delivery);
  }
  // The draft is kept with the task too, so it outlives the pane.
  async restoreMessage(text: string, files: readonly Pick<TaskAttachment, "name" | "path">[]): Promise<boolean> {
    if (!this.canRestoreMessage()) return false;
    const epoch = this.generation;
    try {
      const saved = files.length ? await call(requests.recoverAttachments(this.id, files)) : [];
      if (epoch !== this.generation || !this.canRestoreMessage()) return false;
      const attachments = saved.map(({ id, name, path }) => ({ id, name, path }));
      this.app.drafts.restoreMessage(this.id, text, attachments);
      this.set({ draft: text, attachments });
      this.app.markDrafted(this.id);
      return true;
    } catch (error) {
      if (epoch === this.generation) this.failed(error);
      return false;
    }
  }
  setDraft(text: string): void {
    this.set({ draft: text });
    this.app.rememberDraft(this.id, text);
  }
  setRoleDraft(text: string): void {
    const entry = this.panel.state.role;
    if (entry !== null) this.app.drafts.rememberRole(this.id, entry, text);
    else this.set({ roleDraft: text });
  }
  messageReadiness(role: boolean, suffix = "") {
    const { draft, roleDraft, control, attachments } = this.s;
    const text = role ? roleDraft : draft;
    const limit = messageLimitError(text + suffix, control?.message_limit_bytes);
    const why = this.whyNot() ?? (this.pushing() ? "Updating PR"
      : !control || control.recovering ? "Checking the last run"
      : !role && this.app.store.state.importing.includes(this.id) ? "Waiting for attachments"
      : !text.trim() && (role || !attachments.length) ? "Write a message first" : limit);
    return { limit, why };
  }
  attachmentInput(files: readonly TaskAttachment[], forSend = false) {
    return call(requests.attachmentInput(this.id, files.map(a => a.id), forSend));
  }
  // `to` is the role call the message goes to directly, from the role tab's
  // box; none is the Lead, from the box under the Lead conversation.
  // `now` sends a message to the Lead at once while the task works (⌥↩);
  // otherwise it waits for the Lead to wake.
  sendMessage(to?: number, now = false): void {
    const { why, limit } = this.messageReadiness(to !== undefined);
    if (why) {
      if (limit) this.set({ error: limit, errorOpensSettings: false });
      return;
    }
    if (to !== undefined) return this.send(this.s.roleDraft, { to, shown: true });
    const { draft, attachments, control } = this.s;
    if (!control) return;
    const queue = !now;
    if (attachments.length === 0) return this.send(draft, { shown: true, queue });
    const epoch = this.generation;
    // Reserve this send before asking the host for the attachment paths.
    this.set({ busy: true });
    this.attachmentInput(attachments, true).then(
      (input) => {
        this.finished();
        if (this.generation === epoch) this.send(draft + input.text, { shown: true, queue, questionAtSend: control, input: { text: draft, attachments } });
      },
      (error) => {
        this.finished();
        if (this.generation === epoch) this.failed(error);
      },
    );
  }
  retryOutgoing(id: string): void {
    const retry = this.app.drafts.outgoing(this.id).find(item => item.id === id);
    if (retry?.failure) this.send(retry.text, { shown: true, retry });
  }
  // A chosen option answers exactly like typing its label; the draft stays as it is.
  answer(option: QuestionOption): void {
    this.send(option.label);
  }
  answerText(text: string): void {
    this.send(text);
  }
  // Diff comments go as an ordinary message: queued for the Lead's next wake
  // while the task runs, starting a turn when it is idle. They never answer a sheet; a Lead
  // reply without choices takes them as the answer, like the composer.
  canSendReview(state = this.s): boolean {
    return !this.pushing() && this.canAct(state) && state.control !== null && !state.control.recovering && !this.asksInSheet(state);
  }
  sendReview(text: string, sent: () => void): void {
    if (this.canSendReview()) this.send(text, { sent, queue: true, purpose: "review" });
  }
  // Hands a direct conversation to the Lead as one fixed message; the core
  // adds the conversation itself to the Lead's input.
  sendToLead(role: string, sent?: () => void): void {
    this.send(`Continue with what I discussed with ${role}.`, { sent });
  }
  private send(text: string, options: {
    questionAtSend?: ControlSnapshot;
    input?: Receipt["input"];
    sent?: () => void;
    to?: number;
    shown?: boolean;
    retry?: Receipt;
    purpose?: Receipt["purpose"];
    queue?: boolean;
  } = {}): void {
    const { input, sent, shown, queue } = options;
    const to = options.retry?.to ?? options.to;
    const control = this.s.control;
    if (this.pushing() || !this.canAct() || !control || control.recovering || text.trim() === "") return;
    const error = messageLimitError(text, control.message_limit_bytes);
    if (error) {
      this.set({ error, errorOpensSettings: false });
      return;
    }
    // A message to a role never answers the Lead's question.
    // A poll may replace the question while the host prepares attachments.
    const question = options.questionAtSend ?? control;
    const reply = to !== undefined || (question.question === null && question.limit_question === null)
      ? null : question.workflow_revision;
    const receipt = options.retry ?? this.app.drafts.messageReceipt(this.id, text, reply, {
      to, queue: shown ? !!queue : undefined, input, role: this.panel.state.role, purpose: options.purpose,
    });
    if (options.retry) this.app.drafts.deliveryStatus(this.id, receipt.id);
    this.set({ busy: true });
    const epoch = this.generation;
    call(requests.action(this.id, actions.message({
      session: control.session, id: receipt.id, text, reply: receipt.reply ?? undefined, to, queue: (receipt.queue ?? queue) || undefined,
    }))).then(
      (value) => {
        this.finished();
        this.app.drafts.messageDelivered(this.id, receipt.id);
        sent?.();
        if (this.generation === epoch && this.live) {
          this.applyControl(value.control);
          // A window away from the end would leave the message out of it. A
          // message to a role shows under its call, which the window holds.
          if (to === undefined) void this.latest();
          this.refreshAfterAction(true);
        } else if (shown) {
          this.app.pane(this.id)?.requestRefresh();
        }
        this.scheduleRefresh();
      },
      (error) => {
        this.finished();
        const stale = error instanceof NativeFailure && error.detail.staleQuestion === true;
        // A question that changed first is no failure to retry: the text goes
        // back into the box to answer the new question.
        if (stale) this.app.drafts.messageDelivered(this.id, receipt.id, true);
        this.failed(error, shown && !stale ? (reason) => {
          const failure = { error: reason, uncertain: !(error instanceof NativeFailure && error.detail.hostReported) };
          this.app.drafts.deliveryStatus(this.id, receipt.id, failure);
        } : undefined);
        if (stale) this.poll();
        this.scheduleRefresh();
      },
    );
  }

  // ---- Open PR --------------------------------------------------------------

  // The host keeps the latest job per task even when the pane closes.
  pushCard() {
    const job = this.app.pullRequestJob(this.id);
    const card = this.s.pullRequest;
    if (this.pushing(job)) return job?.working ? job : card === "merging" ? "merging" : "submitting";
    if (card !== null && typeof card !== "number") return card;
    if (!job?.stop || job.id === this.app.store.state.dismissedPush[this.id]
      || job.branch !== this.s.workspace?.branch || this.s.control?.running) return null;
    const row = this.app.taskRow(this.id);
    if (!row || (!job.merging && hasOpenOrMergedPR(row))) return null;
    return job;
  }
  pushing(job = this.app.pullRequestJob(this.id)): boolean {
    const card = this.s.pullRequest;
    return card === "submitting" || card === "merging" || !!job?.working || (typeof card === "number" && (!job || job.id < card));
  }
  // Preview the branch and any files Bremen will commit.
  openPullRequest(merge?: number): void {
    const control = this.s.control;
    if (!this.canAct() || !control || this.pushing()) return;
    this.set({ pullRequest: "reading" });
    this.submit(requests.pullRequestPlan(this.id, control.session), {
      onFailure: () => this.set({ pullRequest: merge ? null : "retry" }),
    }, plan => this.set({ pullRequest: merge ? { merge, plan } : plan }));
  }
  publishBranch(title: string): void {
    const { control, pullRequest: plan } = this.s;
    if (!this.canAct() || this.pushing() || !control || !plan || typeof plan !== "object" || "merge" in plan) return;
    this.set({ pullRequest: "submitting" });
    this.submit(requests.openPullRequest(this.id, control.session, plan, title), {
      onFailure: () => {
        // A stale plan cannot authorize another push, even if the read fails.
        this.set({ pullRequest: "retry" });
        const error = this.s.error;
        this.openPullRequest();
        this.set({ error });
      },
    }, value => {
      this.set({ pullRequest: value.job });
      this.app.refreshHome();
    });
  }
  confirmMerge(): void {
    const { control, pullRequest: card } = this.s;
    if (!this.canAct() || this.pushing() || !control || !card || typeof card !== "object" || !("merge" in card)) return;
    this.set({ pullRequest: "merging" });
    this.submit(requests.mergePullRequest(this.id, control.session, card.plan, card.merge), {
      onFailure: () => this.set({ pullRequest: null }),
    }, value => {
      this.set({ pullRequest: value.job });
      this.app.refreshHome();
    });
  }
  closePullRequest(): void {
    if (this.s.pullRequest === "merging" || this.s.pullRequest === "submitting" || this.s.pullRequest === "reading") return;
    const job = this.app.pullRequestJob(this.id);
    if (job?.stop) this.app.dismissPush(this.id, job.id);
    this.set({ pullRequest: null });
  }
  // Ask <role>: a fixed message to the role with why the push stopped and
  // Git's lines; its next turn ends with Open PR on the result card again.
  askAboutPush(text: string): void {
    this.send(text, { sent: () => this.closePullRequest() });
  }

  // ---- Merge into main ---------------------------------------------------------

  // Read once a run ends with its changes: a stop the user has not answered
  // stays while the branch is the same.
  private mergeRead = 0;
  retryGit(): void {
    const control = this.s.control;
    if (control && !control.running && this.s.gitError) this.loadGitStatus(control.session, this.s.gitError.sync);
  }
  private loadGitStatus(session: string, sync: boolean): void {
    const read = ++this.mergeRead;
    const workspace = this.s.workspace;
    if (workspace?.mode !== "git_worktree" || workspace.retired === true) {
      if (this.s.merge || this.s.gitError) this.set({ merge: null, gitError: null });
      return;
    }
    const epoch = this.generation;
    const current = () => this.generation === epoch && this.live && read === this.mergeRead && !this.s.control?.running;
    call(requests.gitStatus(this.id, session, sync)).then((plan) => {
      if (!current()) return;
      if (plan && "sync_error" in plan) {
        this.set({ merge: null, gitError: { sync: true, text: plan.sync_error } });
        return;
      }
      const old = this.s.merge;
      const stop = old && plan && old.plan.head === plan.head ? old.stop : null;
      const next = plan ? { plan, stop } : null;
      if (this.s.gitError || !sameJSON(old, next)) this.set({ merge: next, gitError: null });
    }, (error) => {
      if (current()) this.set({ merge: null, gitError: { sync: false, text: message(error) } });
    });
  }
  // Merge into main: commit the listed files with the task title, rebase if
  // the starting branch moved on, and fast-forward it.
  mergeIntoMain(title: string): void {
    const control = this.s.control;
    const card = this.s.merge;
    if (!this.canAct() || !control || !card) return;
    // A refusal (a branch moved since the card showed) reads the plan again,
    // so the card says what Merge would now do.
    this.submit(requests.mergeIntoMain(this.id, control.session, card.plan, title), {
      onFailure: () => this.loadGitStatus(control.session, true),
    }, (outcome) => {
      this.set({ merge: outcome.stop === null ? null : { plan: card.plan, stop: outcome } });
      if (outcome.stop === null) {
        this.taskRefresh.needed = true;
        this.app.refreshHome();
      }
    });
  }
  // Keep the branch: no card until the branch moves.
  keepBranch(): void {
    const control = this.s.control;
    const card = this.s.merge;
    if (!control || !card) return;
    this.submit(requests.keepBranch(this.id, control.session, card.plan.head), {},
      () => this.set({ merge: { plan: { ...card.plan, kept: true }, stop: null } }));
  }
  // Ask Lead (or the role): a fixed message with why the merge stopped; the
  // card comes back when its turn ends.
  askAboutMerge(text: string): void {
    this.send(text, { sent: () => this.set({ merge: null }) });
  }

  // ---- Workspace restore ------------------------------------------------------

  workspaceRestoreNotice(state = this.s): WorkspaceRestoreStatus | null {
    const status = state.workspaceRestore;
    if (!status) return null;
    return restoreFailed(status) || (!status.execution_started && state.control?.running !== true) ? status : null;
  }
  rewindFiles(attempt: number, role: string, checkpoint: number): void {
    this.restoreFiles(attempt, role, checkpoint, null);
  }
  // One role working alone has no call to open, so its turn rewinds from the
  // turn's first run.
  rewindTurn(attempt: number, role: string): void {
    this.restoreFrom(attempt, role, null);
  }
  // Whether that turn offers the rewind. Not while the files already stand
  // where it would put them: a second rewind there would replace the first
  // one's Undo with a backup of the rewound files.
  rewindsTurn(attempt: number, state = this.s): boolean {
    const status = state.workspaceRestore;
    const standsThere = !!status && !status.execution_started && appliedRewind(status)?.attempt === attempt;
    return !standsThere && !state.snapshotless.includes(attempt);
  }
  // Why the user rewound: an ordinary message, like diff comments, that the
  // core hands the Lead together with its notice of the rewind. A rewind that
  // took and no run has followed takes one reason: `rewindToExplain` is that
  // rewind for as long as it does, so a reason being written stays through a
  // busy or disconnected moment, and `canExplainRewind` says whether it can go now.
  rewindToExplain(state = this.s): WorkspaceRestoreStatus | null {
    const status = this.workspaceRestoreNotice(state);
    return status !== null && !restoreFailed(status) && status.checkpoint.workspace_snapshot?.phase === "restore"
      && status.checkpoint.id !== this.app.drafts.explainedRewind(this.id) ? status : null;
  }
  canExplainRewind(state = this.s): boolean {
    return this.rewindToExplain(state) !== null && this.canSendReview(state);
  }
  explainRewind(reason: string, sent?: () => void): void {
    const status = this.rewindToExplain();
    if (!status || !this.canExplainRewind()) return;
    this.send(rewindReasonMessage(status, reason, this.app.isAlone(this.id)), {
      queue: true, purpose: "rewind", sent: () => {
        this.app.drafts.rewindExplained(this.id, status.checkpoint.id, reason);
        sent?.();
      },
    });
  }
  recoverFiles(): void {
    const failure = this.rewindFailure;
    // A rejection before a durable receipt needs fresh optimistic-lock tokens.
    if (failure) return this.restoreFrom(failure.attempt, failure.role, failure.undo);
    const status = this.s.workspaceRestore;
    const restore = status?.checkpoint.workspace_snapshot?.restore;
    if (status && restore && restoreAction(status) !== null) {
      const undo = status.checkpoint.workspace_snapshot?.commit != null ? status.checkpoint.id : (restore.undo_of ?? null);
      this.restoreFiles(restore.attempt_id, status.role, status.checkpoint_id, undo);
    }
  }
  // Reads the task's current checkpoint, which the restore must name, then restores.
  private restoreFrom(attempt: number, role: string, undo: number | null): void {
    const control = this.s.control;
    if (!this.canRestoreFiles() || !control) return;
    this.submit(requests.attemptSnapshots(this.id, control.session, attempt), {}, (value) => {
      // Only a saved start can be rewound to, and the core would refuse every
      // try: say why once instead of a line that offers to try again. An undo
      // goes back to its own backup and needs no start.
      const start = value.start?.workspace_snapshot;
      if (undo === null && start?.commit == null) {
        this.rewindFailure = null;
        const point = this.app.isAlone(this.id) ? "turn" : "call";
        this.set({
          snapshotless: [...this.s.snapshotless, attempt],
          error: `Can't rewind files to before this ${point}: ${start?.error ?? "Bremen saved no snapshot before it started."}`,
        });
        return;
      }
      if (value.checkpoint_id != null) this.restoreFiles(attempt, role, value.checkpoint_id, undo);
    });
  }
  private restoreFiles(attempt: number, role: string, checkpoint: number, undo: number | null): void {
    const control = this.s.control;
    if (!this.canRestoreFiles() || !control) return;
    const workflow = { session: control.session, revision: control.revision, workflow: control.workflow_revision };
    const action = undo !== null
      ? actions.undoWorkspaceRestore({ ...workflow, checkpoint, restore: undo })
      : actions.restoreAttempt({ ...workflow, checkpoint, attempt });
    this.restoringFiles = true;
    this.rewindFailureCheckpoint = this.s.workspaceRestore?.checkpoint.id ?? null;
    this.rewindFailure = null;
    this.submit(requests.action(this.id, action), {
      onFailure: () => this.poll(),
      formError: (message) => { this.rewindFailure = { attempt, role, message, undo }; },
    }, (value) => {
      this.changesKey = null;
      this.changesRefresh.needed = true;
      this.afterAction(value.control, false);
    });
  }

  // ---- Team and chat models -----------------------------------------------------

  // Saving a team and changing default accounts can change the resolved
  // members without changing the task's pinned revision.
  refreshTeam(): void {
    const session = this.s.control?.session;
    this.executionVersion++;
    if (session) this.loadExecution(session);
  }
  setChatModel(model: ModelIdentity, effort: Effort): void {
    // The live snapshot's workflow revision; settings read earlier may be a turn old.
    const control = this.s.control;
    if (!control) return;
    this.submit(requests.setChatModel({ taskID: this.id, session: control.session, revision: control.workflow_revision, model, effort }), {},
      () => this.refreshAfterAction(false));
  }
  // From the role's next call, in this task only; the saved team keeps its models.
  setRoleModel(role: string, model: ModelIdentity, effort?: Effort): void {
    const control = this.s.control;
    if (!control) return;
    this.submit(requests.setTaskRoleModel({ taskID: this.id, session: control.session, role, model, effort }), {},
      () => this.refreshAfterAction(false));
  }
  // Any time: while the task works, the Lead's next turn starts under the new team.
  switchTeam(team: { id: number; revision: number }): void {
    const control = this.s.control;
    if (!control) return;
    this.submit(requests.action(this.id, actions.switchTeam({ session: control.session, revision: control.revision, team })), {},
      (value) => this.afterAction(value.control, true));
  }
  // ⌘K's "Change <role>'s model": the Team tab with that role's chip open.
  openRoleChip(role: string): void {
    showPaneTab(this.panel, "team");
    this.set({ roleChip: role });
  }
  closeRoleChip(): void {
    if (this.s.roleChip !== null) this.set({ roleChip: null });
  }
  // Without a project the team works where the role worked.
  promoteChat(project?: string): void {
    const control = this.s.control;
    if (!control) return;
    this.submit(requests.promoteChat({ taskID: this.id, session: control.session, revision: control.workflow_revision, project }), {},
      (value) => {
        this.app.adoptCreated(value, { from: this });
      });
  }

  // ---- Servers ---------------------------------------------------------------

  private serverRead: number | null = null;
  private serverRefreshNeeded = false;
  // Servers a role left running. They outlive the role, so the list has its own read.
  loadServers(session: string, transition = false): void {
    if (!this.live || !this.s.connected || this.s.control?.session !== session) return;
    const epoch = this.generation;
    if (this.serverRead === epoch) {
      this.serverRefreshNeeded ||= transition;
      return;
    }
    this.serverRefreshNeeded = false;
    this.serverRead = epoch;
    const previous = this.s.servers;
    call(requests.taskServers(this.id, session)).then(
      ({ servers }) => {
        // A stop or a new view may have replaced the list during this read.
        if (epoch === this.generation && this.live && this.s.control?.session === session && this.s.servers === previous
          && !sameJSON(previous, servers)) this.set({ servers });
      },
      () => {},
    ).finally(() => {
      if (this.serverRead !== epoch) return;
      this.serverRead = null;
      if (this.serverRefreshNeeded && this.app.store.state.visible) this.loadServers(session);
    });
  }
  stopServer(server: TaskServersReply["servers"][number]): void {
    const control = this.s.control;
    if (!control) return;
    this.submit(requests.stopServer(this.id, control.session, server.reference), {}, (value) => this.set({ servers: value.servers }));
  }

  // ---- Detail and plan ----------------------------------------------------------

  inspect(reference: Parameters<typeof requests.reference>[2]): void {
    const control = this.s.control;
    if (!this.canAct() || !control) return;
    this.submit(requests.reference(this.id, control.session, reference), {},
      (text) => this.app.showDetail({ title: "Saved run evidence", text }));
  }
  // Only the mounted Plan panel consumes this data. Coalesce revision
  // changes while reading and discard the answer if a newer one is due.
  watchPlan(): () => void {
    this.planVisible = true;
    this.planRefresh.needed = true;
    this.planRefresh.resetRetry();
    this.scheduleRefresh();
    return () => { this.planVisible = false; };
  }
  private loadPlan(): void {
    const epoch = this.generation;
    const read = this.planRefresh;
    read.begin();
    call(requests.taskPlan(this.id)).then(
      (plan) => {
        if (!this.acceptRead(read, epoch)) return;
        read.finish(true);
        if (this.planVisible && !read.needed && !sameJSON(plan, this.s.taskPlan)) this.set({ taskPlan: plan });
      },
      () => { if (this.acceptRead(read, epoch)) read.finish(false); },
    ).finally(() => this.scheduleRefresh());
  }

  // ---- Attachments ---------------------------------------------------------------

  // An attachment saved for this task joins the draft's chips.
  attached(list: readonly TaskAttachment[]): void {
    this.set({ attachments: list });
  }
  removeAttachment(id: string): void {
    if (!this.s.attachments.some(item => item.id === id)) return;
    this.set({ attachments: this.app.drafts.removeAttachment(this.id, id) });
    void call(requests.discardTaskDraftAttachment(this.id, id)).catch(error => this.failed(error));
    this.app.markDrafted(this.id);
  }
  // Closing the shared browser can overtake the open command's reply.
  private openingBrowser: number | null = null;
  browserClosed(): void {
    this.openingBrowser = null;
    this.panel.set({ browser: false });
  }
  // The browser opens in this pane's column, in place of the panel; one in a
  // window of its own comes forward there instead.
  openBrowser(port?: number): void {
    const selection = this.selectPanel();
    this.openingBrowser = selection;
    void this.app.openBrowser(this.id, port).then((label) => {
      if (this.openingBrowser !== selection) return;
      this.openingBrowser = null;
      if (!this.live || selection !== this.panelSelection || label === null) return;
      if (!browsers.state.byLabel[label]?.detached) this.panel.set({ browser: true });
    });
  }
}
