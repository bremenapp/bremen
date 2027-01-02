//! Requests accepted by the desktop host and their routing properties.
use super::app_host::Who;
use super::notifications::NotificationPreferences;
use app_core::interactive;
#[cfg(test)]
use app_core::orchestration::Client;
use app_core::orchestration::Provider;
use app_core::timeline::TimelineReference;
use app_core::{AccountUse, CrewRef, RoleBinding, RoleDefinition, RoleOverride, RoleRef};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Open {
        directory: PathBuf,
    },
    // After Open failed on the task store: move it aside (crate::startup).
    StartEmpty {
        directory: PathBuf,
    },
    Home {
        before: Option<i64>,
    },
    TaskActivity {
        task_ids: Vec<i64>,
    },
    TaskFolders {
        before: i64,
    },
    ListedTask {
        task_id: i64,
    },
    OlderTasks {
        before: i64,
    },
    SetTaskExtensions {
        enabled: bool,
    },
    /// Turns automatic CLI updates on or off; answers with Home.
    SetCliAutoUpdate {
        enabled: bool,
    },
    /// Stops a CLI download and deletes what it received; answers with Home.
    CancelCliDownload {
        provider: Provider,
    },
    /// Downloads a CLI again after a failure or Cancel; answers with Home.
    RetryCliDownload {
        provider: Provider,
    },
    RemoveCliCopy {
        provider: Provider,
    },
    /// Switches to the ready CLI release once no task runs that CLI.
    UpdateCli {
        provider: Provider,
    },
    /// Saves which kinds of task alert Bremen posts; answers with Home.
    SetNotifications {
        notifications: NotificationPreferences,
    },
    /// Points a saved project at the folder it moved to; answers with Home.
    RelocateProject {
        project: PathBuf,
        to: PathBuf,
    },
    /// Takes a project out of the recent list; answers with Home.
    RemoveProject {
        project: PathBuf,
    },
    Trash {
        before: Option<app_core::trash::TrashCursor>,
    },
    SetChatModel {
        task_id: i64,
        session: String,
        revision: i64,
        model: app_core::ModelId,
        effort: Option<app_core::Effort>,
    },
    /// Runs one role of a team task on another model and effort from its
    /// next call, for this task only. Without an effort the CLI's default
    /// for the model applies.
    SetTaskRoleModel {
        task_id: i64,
        session: String,
        role: String,
        model: app_core::ModelId,
        effort: Option<app_core::Effort>,
    },
    /// Hands a task where one role works alone to the Auto team. Without a
    /// project it stays in its folder; a project moves a no-folder task into
    /// a new worktree there.
    PromoteChat {
        task_id: i64,
        session: String,
        revision: i64,
        project: Option<PathBuf>,
        base: String,
    },
    NewTask {
        project: Option<PathBuf>,
        base: String,
        who: Who,
        request: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
    ImportAttachment {
        source: PathBuf,
        task_id: Option<i64>,
        draft_id: Option<String>,
    },
    DraftAttachmentIds {
        draft_id: String,
    },
    DiscardDraftAttachment {
        id: String,
        draft_id: String,
    },
    DiscardTaskDraftAttachment {
        task_id: i64,
        id: String,
    },
    RecoverAttachments {
        task_id: i64,
        files: Vec<app_core::thread::MessageFile>,
    },
    AttachmentInput {
        #[serde(default)]
        for_send: bool,
        task_id: Option<i64>,
        ids: Vec<String>,
    },
    TaskPlan {
        task_id: i64,
    },
    WorkspaceRetryInfo {
        task_id: i64,
    },
    RetryWorkspace {
        task_id: i64,
        token: String,
    },
    TaskServers {
        task_id: i64,
        session: String,
    },
    TerminalOpen {
        task_id: i64,
        session: String,
        columns: u16,
        rows: u16,
    },
    TerminalClose {
        task_id: i64,
        session: String,
        terminal_id: String,
    },
    TerminalRead {
        task_id: i64,
        session: String,
        terminal_id: String,
        offset: u64,
    },
    TerminalWrite {
        task_id: i64,
        session: String,
        terminal_id: String,
        bytes: Vec<u8>,
    },
    TerminalResize {
        task_id: i64,
        session: String,
        terminal_id: String,
        columns: u16,
        rows: u16,
    },
    TerminalRestart {
        task_id: i64,
        session: String,
        terminal_id: String,
        columns: u16,
        rows: u16,
    },
    StopServer {
        task_id: i64,
        session: String,
        reference: app_core::ServerRef,
    },
    RenameTask {
        task_id: i64,
        title: String,
    },
    ArchiveTask {
        task_id: i64,
        archived: bool,
    },
    Archive {},
    TrashTask {
        task_id: i64,
    },
    RestoreTask {
        task_id: i64,
    },
    // Permanently deletes one trashed task, or every one when task_id is null.
    DeleteTrashed {
        task_id: Option<i64>,
    },
    Storage {},

    ThreadEarlier {
        task_id: i64,
        before_ordinal: Option<i64>,
        count: usize,
    },
    ThreadLater {
        task_id: i64,
        after_ordinal: i64,
        count: usize,
    },
    ThreadAround {
        task_id: i64,
        ordinal: i64,
        count: usize,
    },
    ThreadFind {
        task_id: i64,
        query: String,
        after: Option<String>,
    },
    ThreadMarkdown {
        task_id: i64,
        lead_name: String,
    },
    // The thread ordinal of the role call an attempt of this task belongs to,
    // for a Lead citation outside the loaded items; null for any other id.
    ThreadCall {
        task_id: i64,
        attempt_id: i64,
    },
    /// Synchronous connection for host tests; the page uses `BeginConnection`.
    #[cfg(test)]
    Connect {
        client: Client,
        /// Optional: discovery runs in an empty app directory without a project.
        workspace: Option<PathBuf>,
        max_percent: f64,
        /// Per-window ceilings that override `max_percent`, keyed by window.
        #[serde(default)]
        limits: BTreeMap<String, f64>,
    },
    BeginConnection {
        provider: Provider,
        account: Option<String>,
        executable: Option<PathBuf>,
        workspace: Option<PathBuf>,
        max_percent: f64,
        #[serde(default)]
        limits: BTreeMap<String, f64>,
    },
    /// Stop the provider's running and queued connection checks.
    CancelConnection {
        provider: Provider,
    },
    /// Run the CLI's own sign-in for a saved account, or for the CLI's
    /// default login when none is saved, then check that account again.
    SignIn {
        provider: Provider,
        account: Option<String>,
    },
    /// Stop the provider's sign-in, or forget its failure.
    CancelSignIn {
        provider: Provider,
    },
    /// Measure the task copies folder and the copies Clean up would remove,
    /// in the background; Home's `task_copies` reports the result.
    MeasureTaskCopies {},
    /// Text for a bug report: versions, a few settings and the last hour of
    /// the diagnostics log.
    Diagnostics {},
    /// Remove the copies of these idle tasks, as the last measurement listed
    /// them. A task that is no longer idle, or whose copy now holds changes,
    /// keeps its copy.
    CleanUpTaskCopies {
        tasks: Vec<i64>,
    },
    /// Sign a new account in to its own profile through the CLI's sign-in,
    /// then connect it beside the provider's other accounts.
    AddAccount {
        provider: Provider,
    },
    /// Make a connected account its subscription's default. Saved roles and
    /// teams that follow the default run on it from their next call.
    SetDefaultAccount {
        /// The usage provider, as Home reports it (openai, anthropic).
        provider: String,
        account: String,
        confirmed_missing: Option<Vec<app_core::MissingModelChoice>>,
    },
    RemoveAccount {
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        /// Omitted for preview; echo the complete preview list to confirm.
        confirmed_uses: Option<Vec<AccountUse>>,
    },
    /// Read an account's usage again in the background; Home reports it while running.
    RefreshUsage {
        /// The usage provider, as Home reports it (openai, anthropic).
        provider: String,
        account: String,
    },
    SetLimits {
        provider: Provider,
        account: Option<String>,
        limits: BTreeMap<String, f64>,
    },
    ProjectInfo {
        project: PathBuf,
    },
    /// The branch each Git folder's checkout is on, read from `.git/HEAD`;
    /// folders that are not Git are left out.
    FolderHeads {
        paths: Vec<PathBuf>,
    },
    /// Publish the first commit only for the confirmed folder snapshot.
    SetUpGit {
        project: PathBuf,
        token: String,
    },
    /// Paths a message may name with `@`; the model decides whether to read them.
    WorkspaceFiles {
        path: PathBuf,
        #[serde(default)]
        query: String,
        draft: Option<String>,
    },
    Crews {},
    /// What saved roles and teams have done, counted from saved calls.
    RecordBook {},
    /// The AGENTS.md and CLAUDE.md of the folder a saved team last ran in.
    TeamRepoFiles {
        team: i64,
    },
    CreateRole {
        definition: RoleDefinition,
    },
    UpdateRole {
        expected: RoleRef,
        definition: RoleDefinition,
    },
    ResetRole {
        expected: RoleRef,
    },
    DeleteRole {
        expected: RoleRef,
    },
    #[serde(rename = "delete_team")]
    DeleteCrew {
        expected: CrewRef,
    },
    #[serde(rename = "update_role_team")]
    UpdateCrewRoles {
        expected: CrewRef,
        bindings: Vec<RoleBinding>,
        planner: Option<i64>,
    },
    #[serde(rename = "create_role_team")]
    CreateCrewFromRoles {
        name: String,
        bindings: Vec<RoleBinding>,
        planner: Option<i64>,
    },
    TaskExecution {
        task_id: i64,
        session: String,
    },
    #[serde(rename = "copy_team")]
    CopyCrew {
        source: CrewRef,
        name: String,
    },
    MissingTaskIds {
        task_ids: Vec<i64>,
    },
    /// What Since you left says about these tasks beside their status.
    TaskRecaps {
        task_ids: Vec<i64>,
    },
    /// Saves a task's team as it runs, the models and effort changed in the
    /// task included, as a new saved team.
    SaveTaskTeam {
        task_id: i64,
        name: String,
    },
    /// A saved team's own instructions, model and effort for one role; an
    /// empty `custom` resets the role to its shared values.
    #[serde(rename = "set_team_role")]
    SetCrewRole {
        expected: CrewRef,
        role: i64,
        custom: RoleOverride,
    },
    PollTaskCreation {
        operation_id: String,
    },
    CancelTaskCreation {
        operation_id: String,
    },
    PrepareTask {
        task_id: i64,
    },
    /// Opens a view of a task beside any other open view, one per split pane.
    OpenTask {
        task_id: i64,
    },
    /// Closes one task view, as when its pane closes or shows another task.
    CloseView {
        task_id: i64,
    },
    /// Closes every task view, as when the window hides.
    Detach {},
    Poll {
        task_id: i64,
        session: String,
        since_revision: Option<i64>,
        report_revision: Option<i64>,
    },
    Action {
        task_id: i64,
        action: interactive::Action,
    },
    Reference {
        task_id: i64,
        session: String,
        reference: TimelineReference,
    },
    AttemptSnapshots {
        task_id: i64,
        session: String,
        attempt_id: i64,
    },
    AttemptFileList {
        task_id: i64,
        session: String,
        attempt_id: i64,
    },
    AttemptDiff {
        task_id: i64,
        session: String,
        attempt_id: i64,
    },
    /// The role call that wrote each line of a task file as it is now.
    LineOwners {
        task_id: i64,
        session: String,
        path: String,
    },
    Diff {
        task_id: i64,
        session: String,
    },
    /// What Open PR would push for a managed task branch.
    PullRequestPlan {
        task_id: i64,
        session: String,
    },
    /// Commit any listed changes and start the push and PR job.
    #[serde(rename = "open_pull_request")]
    PullRequestOpen {
        task_id: i64,
        session: String,
        plan: app_core::PullRequestPlan,
        title: String,
        body: String,
    },
    /// Merge only the PR and commit the user confirmed in this task.
    #[serde(rename = "merge_pull_request")]
    PullRequestMerge {
        task_id: i64,
        session: String,
        plan: app_core::PullRequestPlan,
        number: u64,
    },
    /// What Merge into main would bring into the local starting branch; null
    /// while the task works or when nothing is left to merge.
    GitStatus {
        /// Import before the initial read and after an import failure only.
        sync: bool,
        task_id: i64,
        session: String,
    },
    /// Merge the task branch into its starting branch as the plan says, or
    /// answer where it stopped.
    #[serde(rename = "merge_into_main")]
    MergeIntoMain {
        task_id: i64,
        session: String,
        plan: app_core::MergePlan,
        title: String,
    },
    /// Keep the branch: stop asking to merge it until it moves.
    KeepBranch {
        task_id: i64,
        session: String,
        head: String,
    },
    ShutdownStatus {},
    Shutdown {},
}
#[cfg(test)]
impl Request {
    /// Requests the app build rejects. The Native contract check fails if
    /// the page sends one.
    pub(super) fn only_in_tests(&self) -> bool {
        matches!(self, Self::Connect { .. })
    }
}
