// Host requests. Each operation fixes its reply schema, so a caller cannot pair
// a request with an unrelated reply or build action permissions from arbitrary
// keys. Fields left undefined are omitted from the JSON, as the host expects.
import { arr, bool, int, isTrue, json, nullable, obj, oneOf, record, str, type JSONValue, type Schema } from "./schema";
import {
  MissingModelChoice, AccountRemovalReply, ActionReply, ArchiveReply, AttachmentInputReply, AttachmentRecord, AttemptDiffReply,
  AttemptFileList, AttemptSnapshotsReply, ChatSettingsReply, CloseViewReply, CreatedTaskReply, CrewsReply, DetachReply,
  ExecutionSnapshot, TaskExecution, FolderHead, HomeReply, MergeOutcome, MergePlan, OpenPullRequestReply, PullRequestPlan, ProjectInfoReply, RecordBook, RepoFiles, RoleRevision, ShutdownReply, ShutdownStatus,
  StartEmptyReply, StorageStatus, TaskCreation, TaskRecap, TaskRow, TaskPlanData, TaskServersReply, TaskViewReply, ThreadBatch, ThreadCall, ThreadMarkdown, ThreadMatches, TrashCursor, TrashReply,
  WorkspaceChanges, WorkspaceFilesReply, WorkspaceRetryInfoData, TerminalState, TerminalReadReply, TerminalWriteReply, TerminalCloseReply,
  type AccountUse, type Effort, type ElicitationDecision, type ExecutionReference,
  type ModelIdentity, type NotificationPreferences, type ProcessOwner, type RoleDefinition, type RoleOverride, type RoleReference, type ServerReference,
  type TimelineReference, type Who,
} from "./types";

export interface NativeRequest<Reply> {
  readonly body: { readonly op: string } & Readonly<Record<string, unknown>>;
  readonly reply: Schema<Reply>;
}
function request<Reply>(op: string, reply: Schema<Reply>, fields: Record<string, unknown> = {}): NativeRequest<Reply> {
  return { body: { ...fields, op }, reply };
}

// A crew stores role membership only. Edit or duplicate the role to change settings.
export interface RoleBinding {
  readonly role: RoleReference;
  readonly required: boolean;
}

// The team the user approves: each row is a proposed role by its index, or a
// saved role the user added, with the model and effort it will run with.
export interface TeamApproval {
  readonly roles: readonly {
    readonly proposed?: number;
    readonly role?: RoleReference;
    readonly model: ModelIdentity;
    readonly effort: Effort;
  }[];
  // Whether the task's roles may push the branch and open a PR without asking.
  readonly allow_push?: boolean;
}

// retry tries the same model again now; admission reads usage fresh.
export type LimitChoice =
  | { readonly choice: "wait" | "stop" | "continue_to_100" | "retry" }
  | { readonly choice: "switch"; readonly model: ModelIdentity; readonly effort?: Effort }
  // Makes another account of the stopped subscription its default; the
  // stopped call runs the same model on it (E49).
  | { readonly choice: "default_account"; readonly account: string };

// A role and the model and effort it continues on for this task.
export interface RoleModelChoice { readonly role: string; readonly model: ModelIdentity; readonly effort: Effort }

// Task actions carry the session and revisions the screen last read; the core
// rejects stale ones.
export type TaskAction = Readonly<Record<string, unknown>> & { readonly action: string };
interface Revisioned {
  readonly session: string;
  readonly revision: number;
}
interface Workflow extends Revisioned {
  readonly workflow: number;
}
export const actions = {
  // Use the running delegated attempt ID. The Lead resumes after role cleanup.
  stopRole: (a: Revisioned & { attempt: number }): TaskAction =>
    ({ action: "stop_role", session: a.session, revision: a.revision, attempt_id: a.attempt }),
  run: (a: Workflow): TaskAction =>
    ({ action: "run", session: a.session, revision: a.revision, workflow_revision: a.workflow }),
  // Resume is an explicit cancellation reset; Run alone keeps a stopped task stopped.
  // hand_back: for a task Bremen's quit stopped, the Lead alone continues.
  resume: (a: Workflow & { handBack?: boolean }): TaskAction =>
    ({ action: "resume", session: a.session, revision: a.revision, workflow_revision: a.workflow, hand_back: a.handBack ?? false }),
  cancel: (a: Revisioned & { workflow?: number; owner?: ProcessOwner }): TaskAction =>
    ({ action: "cancel", session: a.session, revision: a.revision, workflow_revision: a.workflow, owner: a.owner }),
  answerLimit: (a: Workflow & { choice: LimitChoice; sameCause?: boolean }): TaskAction =>
    ({
      action: "answer_limit", session: a.session, revision: a.revision, workflow_revision: a.workflow, choice: a.choice,
      same_cause: a.sameCause ?? false,
    }),
  // Move roles whose account signed out to other models for this task, then
  // resume or run it.
  continueOnModels: (a: Workflow & { models: readonly RoleModelChoice[] }): TaskAction =>
    ({ action: "continue_on_models", session: a.session, revision: a.revision, workflow_revision: a.workflow, models: a.models }),
  // Fix the edited team as the task's team and save its new roles to the
  // library. Allowed once, while the proposal is the pending question.
  approveTeam: (a: Workflow & { team: TeamApproval }): TaskAction =>
    ({ action: "approve_team", session: a.session, revision: a.revision, workflow_revision: a.workflow, team: a.team }),
  // Move the task to a saved team. While the task works, the Lead's next
  // turn starts under it; idle, it takes over now.
  switchTeam: (a: Revisioned & { team: { id: number; revision: number } }): TaskAction =>
    ({ action: "switch_team", session: a.session, team: a.team }),
  recover: (a: Workflow & { owner: ProcessOwner }): TaskAction =>
    ({ action: "recover", session: a.session, revision: a.revision, workflow_revision: a.workflow, owner: a.owner }),
  restoreAttempt: (a: Workflow & { checkpoint: number; attempt: number }): TaskAction => ({
    action: "restore_attempt", session: a.session, revision: a.revision, workflow_revision: a.workflow,
    checkpoint: a.checkpoint, attempt_id: a.attempt,
  }),
  undoWorkspaceRestore: (a: Workflow & { checkpoint: number; restore: number }): TaskAction => ({
    action: "undo_workspace_restore", session: a.session, revision: a.revision, workflow_revision: a.workflow,
    checkpoint: a.checkpoint, restore_checkpoint: a.restore,
  }),
  reconcileWorkspace: (a: Workflow & { checkpoint: number }): TaskAction => ({
    action: "reconcile_workspace", session: a.session, revision: a.revision, workflow_revision: a.workflow,
    checkpoint: a.checkpoint,
  }),
  // Echo a platform choice's response; this never accepts an inferred grant.
  // instructions is accepted only with a platform decline choice, saved as a
  // user message, then delivered after the native decline. Session grants must
  // be offered by the platform in the prompt's choices.
  // forTask, on a request whose detail.pushes is true, also allows the task's
  // later plain pushes and PRs without asking.
  respondNative: (a: Revisioned & { request: number; response: JSONValue; instructions?: string; forTask?: boolean }): TaskAction => ({
    action: "respond_native", session: a.session, revision: a.revision, request_id: a.request,
    response: a.response, instructions: a.instructions, for_task: a.forTask,
  }),
  respondElicitation: (a: Revisioned & { request: number; decision: ElicitationDecision; content?: JSONValue }): TaskAction => ({
    action: "respond_elicitation", session: a.session, revision: a.revision, request_id: a.request,
    decision: a.decision, content: a.content,
  }),
  respond: (a: Revisioned & { request: number; accept: boolean }): TaskAction =>
    ({ action: "respond", session: a.session, revision: a.revision, request_id: a.request, accept: a.accept }),
  editPendingMessage: (a: { session: string; id: number; expectedText: string; text: string }): TaskAction => ({
    action: "edit_pending_message", session: a.session, message_id: a.id, expected_text: a.expectedText, text: a.text,
  }),
  deletePendingMessage: (a: { session: string; id: number; expectedText: string }): TaskAction =>
    ({ action: "delete_pending_message", session: a.session, message_id: a.id, expected_text: a.expectedText }),
  // `to` writes to one of the Lead's role calls directly instead of the Lead.
  // `queue` waits for the Lead to wake; the core sends at once when nothing runs.
  message: (a: { session: string; id: string; text: string; reply?: number; to?: number; queue?: boolean }): TaskAction =>
    ({ action: "message", session: a.session, message_id: a.id, text: a.text, reply_to: a.reply, to_attempt: a.to, queue: a.queue }),
  sendQueuedNow: (a: { session: string; id: number; expectedText: string }): TaskAction =>
    ({ action: "send_queued_now", session: a.session, message_id: a.id, expected_text: a.expectedText }),
};

export const requests = {
  shutdownStatus: () => request("shutdown_status", ShutdownStatus),
  open: (directory: string) => request("open", HomeReply, { directory }),
  // Only after `open` of the same directory failed with damaged_store or newer_store.
  startEmpty: (directory: string) => request("start_empty", StartEmptyReply, { directory }),
  home: () => request("home", HomeReply),
  // Last activity by task ID for Since you left candidates outside Home's first page.
  taskActivity: (task_ids: readonly number[]) => request("task_activity", record(nullable(int)), { task_ids }),
  // By task id. A null project means No folder. Titles and statuses come from Home.
  taskFolders: (before: number) => request("task_folders", record(nullable(str)), { before }),
  // One active sidebar row, or null if it is no longer listed.
  listedTask: (task_id: number) => request("listed_task", nullable(TaskRow), { task_id }),
  // Scrolling changes only the sidebar rows. Home owns global counts and alerts.
  olderTasks: (before: number) => request("older_tasks", obj({ tasks: arr(TaskRow), next_before: nullable(int) }), { before }),
  // Saves extension inheritance for newly created tasks and returns fresh Home.
  // Existing task snapshots and running executions keep their original value.
  setTaskExtensions: (enabled: boolean) => request("set_task_extensions", HomeReply, { enabled }),
  setNotifications: (notifications: NotificationPreferences) => request("set_notifications", HomeReply, { notifications }),
  setCliAutoUpdate: (enabled: boolean) => request("set_cli_auto_update", HomeReply, { enabled }),
  cancelCliDownload: (provider: string) => request("cancel_cli_download", HomeReply, { provider }),
  removeCliCopy: (provider: string) => request("remove_cli_copy", HomeReply, { provider }),
  retryCliDownload: (provider: string) => request("retry_cli_download", HomeReply, { provider }),
  updateCli: (provider: string) => request("update_cli", HomeReply, { provider }),
  // Points a saved project at the folder it moved to, which must exist. Its
  // place in projects, its preferences (unless `to` has its own) and the New
  // task default follow. Tasks keep the old folder and its preferences.
  relocateProject: (project: string, to: string) =>
    request("relocate_project", HomeReply, { project, to }),
  // Takes a project out of projects and clears it as the New task default.
  // Its preferences and tasks stay.
  removeProject: (project: string) => request("remove_project", HomeReply, { project }),
  storage: () => request("storage", StorageStatus),
  // Measures task copies in the background; storage's task_copies reports it.
  measureTaskCopies: () => request("measure_task_copies", StorageStatus, {}),
  // Removes the copies of these idle tasks; a task no longer idle keeps its copy.
  cleanUpTaskCopies: (tasks: readonly number[]) =>
    request("clean_up_task_copies", obj({ removed: int, storage: StorageStatus }), { tasks }),
  // Versions, a few settings and the last hour of the diagnostics log.
  diagnostics: () => request("diagnostics", obj({ text: str }), {}),
  openTask: (taskID: number) => request("open_task", TaskViewReply, { task_id: taskID }),
  prepareTask: (taskID: number) => request("prepare_task", TaskViewReply, { task_id: taskID }),
  poll: (taskID: number, session: string, sinceRevision?: number, reportRevision?: number) =>
    request("poll", TaskViewReply, {
      task_id: taskID, session, since_revision: sinceRevision, report_revision: reportRevision,
    }),
  threadEarlier: (taskID: number, beforeOrdinal: number | null, count = 40) =>
    request("thread_earlier", ThreadBatch, { task_id: taskID, before_ordinal: beforeOrdinal, count }),
  threadLater: (taskID: number, afterOrdinal: number, count = 40) =>
    request("thread_later", ThreadBatch, { task_id: taskID, after_ordinal: afterOrdinal, count }),
  threadAround: (taskID: number, ordinal: number, count = 40) =>
    request("thread_around", ThreadBatch, { task_id: taskID, ordinal, count }),
  threadFind: (taskID: number, query: string, after: string | null) =>
    request("thread_find", ThreadMatches, { task_id: taskID, query, after }),
  threadMarkdown: (taskID: number, leadName: string) =>
    request("thread_markdown", ThreadMarkdown, { task_id: taskID, lead_name: leadName }),
  threadCall: (taskID: number, attemptID: number) =>
    request("thread_call", ThreadCall, { task_id: taskID, attempt_id: attemptID }),
  action: (taskID: number, action: TaskAction) => request("action", ActionReply, { task_id: taskID, action }),
  beginConnection: (a: {
    provider: string; account?: string; executable?: string; workspace?: string; maxPercent: number;
    limits?: Readonly<Record<string, number>>;
  }) => request("begin_connection", HomeReply, {
    provider: a.provider, account: a.account, executable: a.executable, workspace: a.workspace,
    max_percent: a.maxPercent, limits: a.limits ?? {},
  }),
  // Stops the provider's queued and running connection checks; see CLIConnectionProgress.
  cancelConnection: (provider: string) => request("cancel_connection", HomeReply, { provider }),
  // Runs the CLI's sign-in for a saved account, or the CLI's own login when
  // account is omitted, then checks that account again; see SignInProgress.
  signIn: (provider: string, account?: string) => request("sign_in", HomeReply, { provider, account }),
  // Signs a new account in to its own profile, then checks and saves it
  // beside the provider's other accounts; asked again while it waits, the
  // CLI opens the browser again.
  addAccount: (provider: string) => request("add_account", HomeReply, { provider }),
  // Makes a connected account its subscription's default; provider is the
  // usage provider (openai, anthropic).
  // Return unavailable model names before switching. Confirm only that exact list.
  setDefaultAccount: (provider: string, account: string, confirmed_missing?: readonly MissingModelChoice[]) =>
    request("set_default_account", oneOf(HomeReply, obj({ missing_models: arr(MissingModelChoice) })), { provider, account, confirmed_missing }),
  // Stops the provider's sign-in, or forgets its failure.
  cancelSignIn: (provider: string) => request("cancel_sign_in", HomeReply, { provider }),
  // Omitting confirmedUses only previews. After confirmation, echo uses
  // unchanged, including [].
  removeAccount: (a: { provider: string; account?: string; profile?: string; confirmedUses?: readonly AccountUse[] }) =>
    request("remove_account", AccountRemovalReply, {
      provider: a.provider, account: a.account, profile: a.profile, confirmed_uses: a.confirmedUses,
    }),
  // Reads one account's usage again in the background; Home lists it as
  // refreshing until the read ends. Provider is the usage provider (openai, anthropic, google).
  refreshUsage: (provider: string, account: string) => request("refresh_usage", HomeReply, { provider, account }),
  setLimits: (provider: string, account: string | undefined, limits: Readonly<Record<string, number>>) =>
    request("set_limits", HomeReply, { provider, account, limits }),
  projectInfo: (project: string) => request("project_info", ProjectInfoReply, { project }),
  folderHeads: (paths: readonly string[]) => request("folder_heads", arr(FolderHead), { paths }),
  setUpGit: (project: string, token: string) => request("set_up_git", obj({ created: isTrue }), { project, token }),
  workspaceFiles: (path: string, query?: string, draft?: string) => request("workspace_files", WorkspaceFilesReply, { path, query, draft }),
  crews: () => request("crews", CrewsReply),
  recordBook: () => request("record_book", RecordBook),
  teamRepoFiles: (team: number) => request("team_repo_files", RepoFiles, { team }),
  pollTaskCreation: (operationID: string) => request("poll_task_creation", TaskCreation, { operation_id: operationID }),
  cancelTaskCreation: (operationID: string) =>
    request("cancel_task_creation", TaskCreation, { operation_id: operationID }),
  createRole: (definition: RoleDefinition) => request("create_role", RoleRevision, { definition }),
  updateRole: (expected: RoleReference, definition: RoleDefinition) =>
    request("update_role", RoleRevision, { expected, definition }),
  deleteRole: (expected: RoleReference) => request("delete_role", CrewsReply, { expected }),
  deleteTeam: (expected: ExecutionReference) => request("delete_team", CrewsReply, { expected }),
  updateRoleTeam: (expected: ExecutionReference, bindings: readonly RoleBinding[]) =>
    request("update_role_team", ExecutionSnapshot, { expected, bindings }),
  createRoleTeam: (name: string, bindings: readonly RoleBinding[]) =>
    request("create_role_team", ExecutionSnapshot, { name, bindings }),
  taskExecution: (taskID: number, session: string) =>
    request("task_execution", TaskExecution, { task_id: taskID, session }),
  // Saves a copy of a saved team, or of an Auto task's approved team.
  copyTeam: (source: ExecutionReference, name: string) => request("copy_team", HomeReply, { source, name }),
  // A task's team as it runs, the models changed in the task included.
  saveTaskTeam: (taskID: number, name: string) => request("save_task_team", HomeReply, { task_id: taskID, name }),
  // An empty override returns the role to its shared values in this team.
  setTeamRole: (expected: ExecutionReference, role: number, custom: RoleOverride) =>
    request("set_team_role", ExecutionSnapshot, { expected, role, custom }),
  trash: (before?: TrashCursor) => request("trash", TrashReply, { before }),
  trashTask: (taskID: number) => request("trash_task", HomeReply, { task_id: taskID }),
  restoreTask: (taskID: number) => request("restore_task", HomeReply, { task_id: taskID }),
  // Deletes a trashed task now, or every one with no task ID.
  deleteTrashed: (taskID?: number) => request("delete_trashed", TrashReply, { task_id: taskID }),
  reference: (taskID: number, session: string, reference: TimelineReference) =>
    request("reference", str, { task_id: taskID, session, reference }),
  attemptSnapshots: (taskID: number, session: string, attemptID: number) =>
    request("attempt_snapshots", AttemptSnapshotsReply, { task_id: taskID, session, attempt_id: attemptID }),
  attemptFileList: (taskID: number, session: string, attemptID: number) =>
    request("attempt_file_list", nullable(AttemptFileList), { task_id: taskID, session, attempt_id: attemptID }),
  attemptDiff: (taskID: number, session: string, attemptID: number) =>
    request("attempt_diff", AttemptDiffReply, { task_id: taskID, session, attempt_id: attemptID }),
  // The role call (attempt ID) that wrote each line of a task file as it is
  // now, first line first; null for a line no call wrote.
  lineOwners: (taskID: number, session: string, path: string) =>
    request("line_owners", arr(nullable(int)), { task_id: taskID, session, path }),
  diff: (taskID: number, session: string) => request("diff", WorkspaceChanges, { task_id: taskID, session }),
  // Open PR, for a task where one role works alone: what the push sends, then
  // commit those files with the task title and push and open the PR.
  pullRequestPlan: (taskID: number, session: string) =>
    request("pull_request_plan", PullRequestPlan, { task_id: taskID, session }),
  openPullRequest: (taskID: number, session: string, plan: PullRequestPlan, title: string) =>
    request("open_pull_request", OpenPullRequestReply, { task_id: taskID, session, plan, title }),
  // Merge into main, for a task whose repository has no remote: what it would
  // bring, then merge it, or Keep the branch until it moves.
  // Since you left's rows: the roles, checks and failed role of these tasks.
  missingTaskIds: (ids: readonly number[]) => request("missing_task_ids", arr(int), { task_ids: ids }),
  taskRecaps: (taskIDs: readonly number[]) => request("task_recaps", arr(TaskRecap), { task_ids: taskIDs }),
  gitStatus: (taskID: number, session: string, sync: boolean) =>
    request("git_status", nullable(oneOf(MergePlan, obj({ sync_error: str }))), { task_id: taskID, session, sync }),
  mergeIntoMain: (taskID: number, session: string, plan: MergePlan, title: string) =>
    request("merge_into_main", MergeOutcome, { task_id: taskID, session, plan, title }),
  keepBranch: (taskID: number, session: string, head: string) =>
    request("keep_branch", json, { task_id: taskID, session, head }),
  detach: () => request("detach", DetachReply),
  closeView: (taskID: number) => request("close_view", CloseViewReply, { task_id: taskID }),
  shutdown: () => request("shutdown", ShutdownReply),
  taskPlan: (taskID: number) => request("task_plan", TaskPlanData, { task_id: taskID }),
  renameTask: (taskID: number, title: string) => request("rename_task", HomeReply, { task_id: taskID, title }),
  archiveTask: (taskID: number, archived: boolean) =>
    request("archive_task", obj({ archived: bool }), { task_id: taskID, archived }),
  archive: () => request("archive", ArchiveReply),
  importAttachment: (source: string, owner: { taskID?: number; draftID?: string }) =>
    request("import_attachment", AttachmentRecord, { source, task_id: owner.taskID, draft_id: owner.draftID }),
  // Only unclaimed, unexpired files still present in this draft.
  draftAttachmentIDs: (draftID: string) => request("draft_attachment_ids", arr(str), { draft_id: draftID }),
  discardDraftAttachment: (id: string, draftID: string) =>
    request("discard_draft_attachment", json, { id, draft_id: draftID }),
  discardTaskDraftAttachment: (taskID: number, id: string) =>
    request("discard_task_draft_attachment", json, { task_id: taskID, id }),
  // Recover saved copies by task ownership, never by importing a path from message text.
  recoverAttachments: (taskID: number, files: readonly { name: string; path: string }[]) =>
    request("recover_attachments", arr(AttachmentRecord), { task_id: taskID, files }),
  // Append text to the user's message only after selecting the attachment IDs.
  // Native sends stable saved paths; callers need not format or parse paths.
  attachmentInput: (taskID: number | undefined, ids: readonly string[], forSend = false) =>
    request("attachment_input", AttachmentInputReply, { task_id: taskID, ids, for_send: forSend }),
  // who and project are independent: without a project the task works in a
  // folder Bremen makes. attachments are draft record IDs from
  // importAttachment; the host claims them before run.
  newTask: (a: { project?: string; base?: string; who: Who; request: string; attachments?: readonly string[] }) =>
    request("new_task", TaskCreation, {
      project: a.project, base: a.base ?? "", who: a.who, request: a.request, attachments: a.attachments ?? [],
    }),
  // Omit effort for the verified CLI/documented default when the current effort does not carry over.
  setChatModel: (a: { taskID: number; session: string; revision: number; model: ModelIdentity; effort?: Effort }) =>
    request("set_chat_model", ChatSettingsReply, {
      task_id: a.taskID, session: a.session, revision: a.revision, model: a.model, effort: a.effort,
    }),
  // Runs one role of a team task on another model and effort from its next
  // call, for this task only; the saved team stays as it is. Omit effort for
  // the CLI's default when the current effort does not carry over.
  setTaskRoleModel: (a: { taskID: number; session: string; role: string; model: ModelIdentity; effort?: Effort }) =>
    request("set_task_role_model", json, {
      task_id: a.taskID, session: a.session, role: a.role, model: a.model, effort: a.effort,
    }),
  // Hands a task where one role works alone to the Auto team. Without a
  // project it stays where it works; a project moves a no-folder task there.
  promoteChat: (a: { taskID: number; session: string; revision: number; project?: string; base?: string }) =>
    request("promote_chat", CreatedTaskReply, {
      task_id: a.taskID, session: a.session, revision: a.revision, project: a.project, base: a.base ?? "",
    }),
  // Restores a built-in role's instructions, symbol and connected recommended
  // model. No available candidate leaves the model unset. Existing tasks keep
  // their pinned role revisions. Custom roles have no built-in default.
  resetRole: (expected: RoleReference) => request("reset_role", RoleRevision, { expected }),
  terminalOpen: (taskID: number, session: string, columns: number, rows: number) =>
    request("terminal_open", TerminalState, { task_id: taskID, session, columns, rows }),
  terminalClose: (taskID: number, session: string, terminalID: string) =>
    request("terminal_close", TerminalCloseReply, { task_id: taskID, session, terminal_id: terminalID }),
  terminalRead: (taskID: number, session: string, terminalID: string, offset: number) =>
    request("terminal_read", TerminalReadReply, { task_id: taskID, session, terminal_id: terminalID, offset }),
  terminalWrite: (taskID: number, session: string, terminalID: string, bytes: readonly number[]) =>
    request("terminal_write", TerminalWriteReply, { task_id: taskID, session, terminal_id: terminalID, bytes }),
  terminalResize: (taskID: number, session: string, terminalID: string, columns: number, rows: number) =>
    request("terminal_resize", TerminalState, { task_id: taskID, session, terminal_id: terminalID, columns, rows }),
  terminalRestart: (taskID: number, session: string, terminalID: string, columns: number, rows: number) =>
    request("terminal_restart", TerminalState, { task_id: taskID, session, terminal_id: terminalID, columns, rows }),
  taskServers: (taskID: number, session: string) => request("task_servers", TaskServersReply, { task_id: taskID, session }),
  stopServer: (taskID: number, session: string, reference: ServerReference) =>
    request("stop_server", TaskServersReply, { task_id: taskID, session, reference }),
  // Available without an open task view, including creation failures that have
  // retained_task_id but no workflow. Show preserved_path and checkout_commit
  // before retryWorkspace; token is bound to the current preparation record.
  workspaceRetryInfo: (taskID: number) => request("workspace_retry_info", WorkspaceRetryInfoData, { task_id: taskID }),
  // Explicit retry allocates a new directory and branch, preserving every old
  // partial file. pollTaskCreation/cancelTaskCreation use the returned operation_id.
  // Cancelling a retry preserves the existing task and its conversation.
  retryWorkspace: (taskID: number, token: string) =>
    request("retry_workspace", TaskCreation, { task_id: taskID, token }),
};
