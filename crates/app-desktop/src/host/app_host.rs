//! The app's host: the store, the task runtime, the settings file and one
//! core view for each task a pane shows (two in split view). `open_task`
//! opens a view, `close_view` closes one, and `detach` closes all of them when
//! the window hides.
use super::notifications::NotificationPreferences;
use anyhow::{bail, ensure, Context, Result};
use app_core::interactive::{
    self, RuntimeConfig, TaskController, TaskListItem, TaskRuntime, TaskStatusKind,
};
use app_core::orchestration::{self as flow, Client, Provider};
use app_core::timeline::{TimelineReader, TimelineReference};
use app_core::{
    AccountUse, Crew, CrewRef, CrewRevision, CrewSelection, GitStart, ModelPolicy, Policy,
    RoleBinding, RoleDefinition, RoleOverride, RoleRef, Store, Task,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const DESKTOP_PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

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
        before: Option<i64>,
    },
    ChatSettings {
        task_id: i64,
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
    DiscardDraftAttachment {
        id: String,
        draft_id: String,
    },
    AttachmentInput {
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
    /// Makes a plain folder a repository with one commit; answers as `ProjectInfo`.
    SetUpGit {
        project: PathBuf,
    },
    /// Paths a message may name with `@`; the model decides whether to read them.
    WorkspaceFiles {
        path: PathBuf,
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
    /// What Open PR would push for a task where one role works alone.
    PullRequestPlan {
        task_id: i64,
        session: String,
    },
    /// Commits the files the plan named with the task title, then pushes and
    /// opens the PR in the background; answers the job's id, which Home's
    /// `pull_request_jobs` then reports.
    #[serde(rename = "open_pull_request")]
    PullRequestOpen {
        task_id: i64,
        session: String,
        plan: app_core::PullRequestPlan,
        title: String,
    },
    /// What Merge into main would bring into the local starting branch; null
    /// while the task works or when nothing is left to merge.
    MergePlan {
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

/// The settings version this build reads and writes.
pub(crate) const SETTINGS_VERSION: u32 = 1;

/// A newer Bremen saved settings this build would drop fields from. The file
/// records no app version. A saved version equal to `SETTINGS_VERSION` means
/// a newer build added fields without raising it.
#[derive(Debug)]
pub(crate) struct NewerSettings {
    pub(crate) saved_version: Option<u64>,
}

impl std::fmt::Display for NewerSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A newer version of Bremen saved these app settings. Install that version or a later one to open them.")
    }
}

impl std::error::Error for NewerSettings {}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub(super) version: u32,
    #[serde(default)]
    pub(super) starter_version: u32,
    #[serde(default)]
    pub(super) new_task_defaults: NewTaskDefaults,
    #[serde(default)]
    pub(super) task_execution: app_core::TaskSettings,
    pub(super) runtime: RuntimeConfig,
    /// Connection-time overrides, including windows not yet reported.
    #[serde(default)]
    pub(super) quota_overrides: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>,
    #[serde(default)]
    pub(super) role_defaults_initialized: bool,
    pub(super) projects: Vec<PathBuf>,
    #[serde(default)]
    pub(super) project_preferences: BTreeMap<PathBuf, ProjectPreferences>,
    #[serde(default)]
    pub(super) notifications: NotificationPreferences,
    /// Bremen switches its CLI copies to newer releases that pass its check.
    #[serde(default = "enabled")]
    pub(super) cli_auto_update: bool,
}
fn enabled() -> bool {
    true
}
/// Who works on a new task: Auto, a saved team, or one saved role alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Who {
    #[default]
    Auto,
    Team {
        id: i64,
    },
    Role {
        id: i64,
    },
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct NewTaskDefaults {
    #[serde(default)]
    pub(super) who: Option<Who>,
    /// Older settings saved only a team; read it once, never write it.
    #[serde(default, skip_serializing)]
    pub(super) team_id: Option<i64>,
    pub(super) project: Option<PathBuf>,
}
impl NewTaskDefaults {
    pub(super) fn who(&self) -> Who {
        self.who
            .or(self.team_id.map(|id| Who::Team { id }))
            .unwrap_or_default()
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            starter_version: 2,
            new_task_defaults: NewTaskDefaults::default(),
            task_execution: app_core::TaskSettings::default(),
            runtime: RuntimeConfig {
                clients: vec![],
                catalog: vec![],
                policy: Policy {
                    revision: "desktop-unconfigured".into(),
                    models: vec![],
                },
            },
            quota_overrides: BTreeMap::new(),
            role_defaults_initialized: false,
            projects: vec![],
            project_preferences: BTreeMap::new(),
            notifications: NotificationPreferences::default(),
            cli_auto_update: true,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectPreferences {
    pub(super) display_name: Option<String>,
    pub(super) hidden: bool,
    /// Who worked on the last task started in this folder; New task picks it
    /// again when the folder is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) who: Option<Who>,
}

pub(crate) struct AppHost {
    pub(super) directory: PathBuf,
    // Hold the file description for the app's entire lifetime, not each window.
    pub(super) _claim: File,
    pub(super) settings: Settings,
    pub(super) store: Store,
    pub(super) reader: TimelineReader,
    pub(super) runtime: TaskRuntime,
    // One view per shown task: two while the window is split.
    pub(super) views: Vec<(i64, TaskController)>,
    pub(super) closing: bool,
    pub(super) creation: Option<crate::task_creation::Creation>,
    pub(super) connection: crate::connections::Connection,
    pub(super) cli_copies: crate::cli_copies::CliCopies,
    /// Tests start no downloads unless they ask for them.
    pub(super) cli_copies_scheduled: bool,
    pub(super) cli_logins: crate::cli_login::CliLogins,
    pub(super) sign_in: crate::sign_in::SignIn,
    pub(super) cli_checks: crate::cli_checks::Checks,
    pub(super) usage_refresh: crate::usage_refresh::UsageRefresh,
    pub(super) pull_requests: crate::pull_requests::PullRequests,
    pub(super) merge_times: crate::merge_times::MergeTimes,
    pub(super) folder_probe: crate::folder_probe::FolderProbe,
    pub(super) task_copies: crate::task_copies::TaskCopies,
    pub(super) maintenance: Option<crate::storage::Maintenance>,
    pub(super) _changes: app_core::changes::ChangeSubscription,
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.runtime.request_stop();
        if let Some(policy) = self.runtime.metadata_policy() {
            policy.close();
        }
        // Stop workers before the host's file claim is released by field drop.
        // Explicit Shutdown reports failures; this is only the unwind fallback.
        if let Some(maintenance) = &self.maintenance {
            maintenance.request_stop();
        }
        if let Some(creation) = &mut self.creation {
            let _ = creation.stop();
        }
        let _ = self.runtime.shutdown();
        let _ = self.connection.stop();
        self.cli_checks.stop();
        self.cli_copies.stop();
        self.maintenance.take();
        // A forked child may still hold this file description before exec.
        // Release the claim after execution workers stop and metadata settings
        // writes are revoked.
        // SAFETY: the File owns a live descriptor for this call. flock has no
        // pointer arguments; std does not expose the required nonblocking advisory lock.
        unsafe { libc::flock(self._claim.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Product decision: Home offers the 20 folders tasks started in most recently.
const RECENT_PROJECTS: usize = 20;

impl AppHost {
    /// Claims the app data in `directory` for this process until the file
    /// closes. The lock protects the native host, while core supervisor claims
    /// still protect individual writers from other tools opening the same
    /// database.
    pub(crate) fn claim(directory: &Path) -> Result<File> {
        let claim = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("desktop.lock"))?;
        ensure!(
            // SAFETY: the File owns a live descriptor for this call. flock has no
            // pointer arguments; std does not expose the required nonblocking advisory lock.
            unsafe { libc::flock(claim.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "Another app instance is already using this store"
        );
        Ok(claim)
    }

    /// The canonical folder this host opened.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn open(directory: &Path) -> Result<Self> {
        ensure!(
            directory.is_absolute(),
            "The app storage path must be absolute"
        );
        // Read the user's shell PATH while the app opens, off the request path.
        std::thread::spawn(|| {
            app_core::providers::user_path();
        });
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let directory = directory.canonicalize()?;
        let claim = Self::claim(&directory)?;
        app_core::diagnostics::install(&directory);
        app_core::diagnostic!("host", "opened");
        let config_path = directory.join("settings.json");
        let (mut settings, mut migrated) = (|| -> Result<(Settings, bool)> {
            let result = if config_path.try_exists()? {
                ensure!(
                    fs::metadata(&config_path)?.len() <= 1024 * 1024,
                    "The app settings file is too large"
                );
                let mut value: Value = serde_json::from_slice(&fs::read(&config_path)?)?;
                // Newer builds have added fields without raising the version.
                // Refuse a newer version or field; the next save would drop it.
                let saved_version = value.get("version").and_then(Value::as_u64);
                if saved_version > Some(u64::from(SETTINGS_VERSION)) {
                    return Err(NewerSettings { saved_version }.into());
                }
                let legacy_catalog = value
                    .as_object_mut()
                    .context("Invalid app settings format")?
                    .remove("catalog");
                let migrated_catalog = legacy_catalog.is_some();
                if let Some(catalog) = legacy_catalog {
                    value
                        .get_mut("runtime")
                        .and_then(Value::as_object_mut)
                        .context("Invalid runtime settings")?
                        .insert("catalog".into(), catalog);
                }
                // Retire rollback metadata without rewriting saved clients or tasks.
                let legacy_clients = value
                    .as_object_mut()
                    .context("Invalid app settings format")?
                    .remove("previous_clients")
                    .is_some();
                let settings = serde_json::from_value::<Settings>(value).map_err(|error| {
                    let text = error.to_string();
                    if text.starts_with("unknown field") || text.starts_with("unknown variant") {
                        anyhow::Error::new(NewerSettings { saved_version })
                    } else {
                        error.into()
                    }
                })?;
                (settings, migrated_catalog || legacy_clients)
            } else {
                (Settings::default(), false)
            };
            ensure!(
                result.0.version == SETTINGS_VERSION,
                "Invalid app settings format"
            );
            Ok(result)
        })()
        .with_context(|| format!("Could not load settings from {}", config_path.display()))?;
        // Bind historical provider-only clients from their saved catalog without
        // touching logins, model selections or task snapshots.
        for client in &mut settings.runtime.clients {
            if client.account.is_none() && client.profile.is_none() {
                let accounts: std::collections::BTreeSet<_> = settings
                    .runtime
                    .catalog
                    .iter()
                    .filter(|m| m.model.provider == client.provider.identity().0)
                    .map(|m| m.model.account.clone())
                    .collect();
                ensure!(
                    accounts.len() <= 1,
                    "Could not verify the existing connection's account"
                );
                if let Some(account) = accounts.into_iter().next() {
                    client.account = Some(account);
                    client.label = Some("Existing account".into());
                    migrated = true;
                }
            }
        }
        let database = directory.join("tasks.sqlite");
        // Create the database owner-only before SQLite does, but never open an
        // existing one here: closing any descriptor of a file releases every
        // POSIX lock this process holds on it, and a store already open in
        // this process holds the shared lock that stops another process from
        // treating the database as abandoned and truncating its WAL on close.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&database)
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let mut store = Store::open(&database).with_context(|| {
            format!("Could not open the task database at {}", database.display())
        })?;
        if settings.starter_version == 0 {
            store.migrate_starter_presets()?;
            settings.quota_overrides.clear();
            for model in &mut settings.runtime.policy.models {
                for limit in &mut model.limits {
                    limit.max_percent = 100.0;
                }
            }
            settings.starter_version = 1;
            migrated = true;
        }
        // Version 2 added Deploy to the default roles, which no longer hold
        // it. A library that has Deploy keeps it as the user's role.
        if settings.starter_version < 2 {
            settings.starter_version = 2;
            migrated = true;
        }
        let reader = TimelineReader::open(&database)
            .with_context(|| format!("Could not read task history from {}", database.display()))?;
        let mut runtime = TaskRuntime::try_new(&database, settings.runtime.clone())?;
        let settings_directory = directory.clone();
        runtime.configure_metadata_policy(Box::new(move |policy, observations| {
            super::quota_settings::observe(&settings_directory, policy, observations)
        }))?;
        let settings_directory = directory.clone();
        runtime.configure_connection_writer(Box::new(move |policy, client, catalog| {
            super::quota_settings::save_connection(&settings_directory, policy, client, catalog)
        }))?;
        runtime.attach_metadata_store(&mut store);
        // Stop CLI groups a crash or forced quit left running.
        if let Err(error) = runtime.stop_left_running() {
            app_core::diagnostic!(
                "host",
                "could not stop CLI processes left by the previous run: {error:#}"
            );
        }
        let changes = store.observe_changes(crate::bridge::store_changed);
        let maintenance = Some(crate::storage::Maintenance::start(
            directory.clone(),
            crate::bridge::storage_changed,
        )?);
        let mut host = Self {
            cli_copies: crate::cli_copies::CliCopies::open(
                &directory,
                crate::cli_release::Sources::official(),
            ),
            // DESKTOP_CLI_DOWNLOADS=off keeps test runs of the real host offline.
            cli_copies_scheduled: !cfg!(test)
                && std::env::var_os("DESKTOP_CLI_DOWNLOADS").is_none_or(|v| v != "off"),
            cli_logins: Default::default(),
            connection: Default::default(),
            sign_in: Default::default(),
            cli_checks: Default::default(),
            usage_refresh: Default::default(),
            pull_requests: Default::default(),
            merge_times: Default::default(),
            folder_probe: Default::default(),
            task_copies: Default::default(),
            _changes: changes,
            maintenance,
            directory,
            _claim: claim,
            settings,
            store,
            reader,
            runtime,
            views: Vec::new(),
            closing: false,
            creation: None,
        };
        if migrated {
            host.save_settings(&host.settings)?;
        }
        host.sync_account_labels(&host.settings)?;
        host.finish_account_removal()?;
        let releases = host.directory.join("cli/releases.json");
        if migrated || releases.try_exists().unwrap_or(true) {
            // Retired cache cleanup must not make saved connections or tasks
            // inaccessible when a volume is unavailable or files are protected.
            if let Err(error) = crate::connections::retire_legacy_data(
                &host.directory,
                &host.settings.runtime.clients,
            ) {
                app_core::diagnostic!("host", "could not clean up legacy CLI data: {error:#}");
            }
        }
        host.fill_recommended_roles()?;
        if !host.settings.role_defaults_initialized {
            host.settings.role_defaults_initialized = true;
            host.save_settings(&host.settings)?;
        }
        host.check_cli_versions();
        Ok(host)
    }

    /// Retain evidence published by a worker while the host prepared this settings edit.
    pub(super) fn replace_settings(&mut self, mut next: Settings) -> Result<()> {
        self.runtime.refresh_configuration(&mut next.runtime)?;
        self.settings = next;
        Ok(())
    }

    pub(super) fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.runtime
            .save_configuration(&settings.runtime, |runtime| {
                let mut saved = settings.clone();
                saved.runtime = runtime.clone();
                Self::write_settings(&self.directory, &saved)
            })?;
        self.sync_account_labels(settings)
    }

    pub(super) fn write_settings(directory: &Path, settings: &Settings) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(settings)?;
        ensure!(
            bytes.len() <= 1024 * 1024,
            "The app settings file is too large"
        );
        app_core::durable_file::replace(&directory.join("settings.json"), &bytes)?;
        crate::bridge::changed();
        Ok(())
    }

    pub(super) fn internal_workspace(&self, path: &Path) -> bool {
        [
            "chats",
            "conversations",
            "role-recommendations",
            "discovery",
        ]
        .iter()
        .any(|name| path.starts_with(self.directory.join(name)))
    }

    // One page of tasks, newest first; the cursor points past its last row.
    pub(super) fn page(&self, mut page: Vec<TaskListItem>) -> (Vec<TaskListItem>, Option<i64>) {
        let has_more = page.len() > 50;
        page.truncate(50);
        let next_before = page.last().filter(|_| has_more).map(|task| task.id);
        (page, next_before)
    }

    // The role calls at work in each running team task on the page, oldest
    // first, for the sidebar's lines under the task; a task with none is left
    // out. Only running team tasks are looked up: the status check skips
    // queries that would come back empty, and a role alone has no calls.
    fn working_roles(
        &self,
        tasks: &[TaskListItem],
    ) -> Result<BTreeMap<i64, Vec<app_core::RunningRole>>> {
        let mut working = BTreeMap::new();
        for task in tasks {
            let running = task
                .status
                .as_ref()
                .is_some_and(|status| status.kind == TaskStatusKind::Running);
            if !running || task.alone.is_some() {
                continue;
            }
            let roles = self.store.running_roles(task.id)?;
            if !roles.is_empty() {
                working.insert(task.id, roles);
            }
        }
        Ok(working)
    }

    // Saved clients with the kind of a failed check, which is not saved.
    fn clients_value(&self) -> Result<Vec<Value>> {
        self.settings
            .runtime
            .clients
            .iter()
            .map(|client| {
                let mut value = serde_json::to_value(client)?;
                if let Some(failure) = &client.connection_failure {
                    let mut failure = failure.clone();
                    self.copy_login(client.provider, &mut failure);
                    value["connection_failure"] = serde_json::to_value(failure)?;
                }
                Ok(value)
            })
            .collect()
    }

    pub(super) fn home(&self, before: Option<i64>) -> Result<Value> {
        let mut overview = self.runtime.overview(before, 51)?;
        let (tasks, next_before) = self.page(std::mem::take(&mut overview.tasks));
        // A PR merged on GitHub whose output carried no time gets one lookup.
        self.merge_times.request(
            &self.directory.join("tasks.sqlite"),
            tasks
                .iter()
                .flat_map(|task| &task.pull_requests)
                .filter(|pr| pr.state == "merged" && pr.merged_ms.is_none())
                .map(|pr| pr.url.clone())
                .collect::<Vec<_>>(),
        );
        // Older pages are read for their rows alone.
        let working_roles = if before.is_none() {
            self.working_roles(&tasks)?
        } else {
            BTreeMap::new()
        };
        let projects: Vec<_> = self
            .settings
            .projects
            .iter()
            .filter(|path| !self.internal_workspace(path))
            .collect();
        let project_preferences: BTreeMap<_, _> = self
            .settings
            .project_preferences
            .iter()
            .filter(|(path, _)| !self.internal_workspace(path))
            .collect();
        let listed: BTreeSet<_> = projects
            .iter()
            .copied()
            .chain(project_preferences.keys().copied())
            .collect();
        self.folder_probe
            .probe(listed.iter().copied().cloned().collect());
        let folder_missing = self.folder_probe.gone(listed);
        let usage = self.store.usage_windows()?;
        let current_policy = self.runtime.policy()?;
        let mut policy = serde_json::to_value(&current_policy)?;
        policy["windows"] = serde_json::to_value(current_policy.windows())?;
        Ok(
            json!({ "tasks": tasks, "next_before": next_before, "working_roles": working_roles, "response_needed": overview.response_needed, "active_tasks": overview.active_tasks, "notification_tasks": overview.notification_tasks, "notifications": self.settings.notifications, "cli_auto_update": self.settings.cli_auto_update, "usage": usage, "teams": self.store.saved_crews()?.iter().map(CrewRevision::crew_display_value).collect::<Result<Vec<_>>>()?,
            "clients": self.clients_value()?, "catalog": self.catalog_value()?,
            "new_task_defaults": {"who": self.settings.new_task_defaults.who(), "project": self.settings.new_task_defaults.project},
            "task_execution": self.settings.task_execution,
            "recommendations": app_core::recommendations::calculate(&self.settings.runtime.clients, &self.settings.runtime.catalog),
            "projects": projects,
            "project_preferences": project_preferences,
            "folder_missing": folder_missing,
            "policy": policy,
            "directory": self.directory, "closing": self.closing,
            "connections": (DESKTOP_PROVIDERS.map(|provider| json!({
                "provider": provider,
                "usage_provider": provider.identity().0,
                "display_name": provider.properties().display_name,
                "cli_name": provider.properties().cli_name,
                "login_command": self.login_command(provider),
                "cli": self.cli_copies.status(provider),
                "cli_login": self.cli_logins.get(provider),
                "brand_key": provider.properties().brand_key,
                "model_menu_order": provider.properties().model_menu_order,
                "multiple_accounts": provider.properties().multiple_accounts,
                "executable": self.settings.runtime.clients.iter().find(|c| c.provider == provider).map(|c| &c.executable),
                "inheritance": provider.inheritance(self.settings.task_execution.inherit_cli_extensions),
            }))),
            "connection_checks": self.connection.snapshots().into_iter().map(|mut snapshot| {
                snapshot.inheritance = snapshot.provider.inheritance(self.settings.task_execution.inherit_cli_extensions);
                if let Some(failure) = snapshot.failure.as_mut() {
                    self.copy_login(snapshot.provider, failure);
                }
                snapshot
            }).collect::<Vec<_>>(), "sign_in": self.sign_in.progress(),
            "default_accounts": self.store.default_accounts()?,
            "storage": self.storage_value()?,
            "usage_failures": self.usage_refresh.failures(),
            "pull_request_jobs": self.pull_requests.jobs(),
            "usage_refreshing": self.usage_refresh.running().into_iter().map(|(provider, account)| json!({"provider": provider, "account": account})).collect::<Vec<_>>() }),
        )
    }

    pub(super) fn update_project_preferences(
        &mut self,
        project: &Path,
        update: impl FnOnce(&mut ProjectPreferences),
    ) -> Result<()> {
        // Use the saved project identity, even when its folder is unavailable.
        // Preferences outlive the bounded recent-project menu and task pages.
        ensure!(
            project.is_absolute(),
            "Specify the full project folder path"
        );
        ensure!(
            !self.internal_workspace(project),
            "Internal workspaces have no project preferences"
        );
        let current = self.settings.project_preferences.get(project);
        let mut preferences = current.cloned().unwrap_or_default();
        update(&mut preferences);
        let preferences = (preferences != ProjectPreferences::default()).then_some(preferences);
        if current == preferences.as_ref() {
            return Ok(());
        }
        let mut next = self.settings.clone();
        if let Some(preferences) = preferences {
            next.project_preferences.insert(project.into(), preferences);
        } else {
            next.project_preferences.remove(project);
        }
        self.save_settings(&next)?;
        self.replace_settings(next)?;
        Ok(())
    }

    // Settings alone follow a moved project: the recent list keeps its place,
    // the new folder takes the old one's preferences unless it has its own,
    // and the New task default follows. The old preferences stay for the
    // tasks that still record the old folder; their worktrees and snapshot
    // refs are linked to it, so tasks are not moved.
    pub(super) fn relocate_project(&mut self, project: &Path, to: &Path) -> Result<()> {
        ensure!(
            self.settings.projects.iter().any(|p| p == project)
                || self.settings.project_preferences.contains_key(project),
            "This project is no longer in the list"
        );
        app_core::folder_access::ensure(to)?;
        let to = to
            .canonicalize()
            .ok()
            .filter(|to| to.is_dir())
            .context("Select a folder that exists")?;
        ensure!(
            !self.internal_workspace(&to),
            "Choose a folder outside Bremen's data"
        );
        let mut next = self.settings.clone();
        next.projects.retain(|p| p != &to || p == project);
        match next.projects.iter().position(|p| p == project) {
            Some(index) => next.projects[index] = to.clone(),
            None => {
                next.projects.insert(0, to.clone());
                next.projects.truncate(RECENT_PROJECTS);
            }
        }
        if let Some(preferences) = next.project_preferences.get(project).cloned() {
            next.project_preferences
                .entry(to.clone())
                .or_insert(preferences);
        }
        if next.new_task_defaults.project.as_deref() == Some(project) {
            next.new_task_defaults.project = Some(to);
        }
        self.save_settings(&next)?;
        self.replace_settings(next)
    }

    // Preferences stay: they name the project's tasks, which remain.
    pub(super) fn remove_project(&mut self, project: &Path) -> Result<()> {
        let mut next = self.settings.clone();
        next.projects.retain(|p| p != project);
        if next.new_task_defaults.project.as_deref() == Some(project) {
            next.new_task_defaults.project = None;
        }
        if next.projects == self.settings.projects
            && next.new_task_defaults.project == self.settings.new_task_defaults.project
        {
            return Ok(());
        }
        self.save_settings(&next)?;
        self.replace_settings(next)
    }

    pub(super) fn catalog_value(&self) -> Result<Value> {
        let mut catalog = serde_json::to_value(&self.settings.runtime.catalog)?;
        for entry in catalog
            .as_array_mut()
            .expect("The model catalog serializes as an array")
        {
            let fields = entry
                .as_object_mut()
                .expect("A model capability is an object");
            fields.remove("unavailable_efforts");
            fields.remove("unavailable_speeds");
            entry["account_label"] = self
                .settings
                .runtime
                .clients
                .iter()
                .find(|c| {
                    c.provider.identity().0 == entry["model"]["provider"].as_str().unwrap_or("")
                        && c.account.as_deref() == entry["model"]["account"].as_str()
                })
                .and_then(|c| c.label.as_deref())
                .map(Value::from)
                .unwrap_or(Value::Null);
        }
        Ok(catalog)
    }

    pub(super) fn crews(&self) -> Result<Value> {
        Ok(json!({
            "crews": self.store.crews()?.iter().map(Crew::display_value).collect::<Result<Vec<_>>>()?,
            "models": self.catalog_value()?,
        }))
    }

    #[cfg(test)]
    pub(super) fn connect(
        &mut self,
        mut client: Client,
        workspace: Option<&Path>,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        ensure!(
            !self.connection.busy(),
            "Wait for CLI connection verification before changing settings"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        crate::connections::find_executable(client.provider, Some(&client.executable))?;
        let percentages = std::iter::once(&max_percent).chain(overrides.values());
        for value in percentages {
            ensure_percent(*value)?;
        }
        // Discovery reads account metadata only. Without a project it runs in an
        // empty app-owned directory, never in the user's home or a project.
        let workspace = match workspace {
            Some(path) => path.canonicalize()?,
            None => {
                let path = self.directory.join("discovery");
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&path)?;
                path.canonicalize()?
            }
        };
        ensure!(workspace.is_dir(), "Select a project folder");
        // Legacy Connect requests omit account. Bind an existing profile before
        // reading its permission; discovery still verifies the actual login.
        if client.account.is_none() {
            client.account = self
                .settings
                .runtime
                .clients
                .iter()
                .find(|saved| saved.provider == client.provider && saved.profile == client.profile)
                .and_then(|saved| saved.account.clone());
        }
        let discovery = client.discover(&mut self.store, &workspace)?;
        self.accept_connection(client, &discovery, max_percent, overrides)
    }

    pub(super) fn accept_connection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        let catalog = discovery.capabilities();
        ensure!(
            !catalog.is_empty(),
            "Could not find supported models for the connected account"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        let observations = discovery.observations();
        self.store.observe_quota_metadata(observations)?;
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let client = self.bind_client(client, discovery)?;
        let provider = client.provider.identity().0;
        let account = discovery.account();
        let mut next = self.settings.clone();
        if let Some(saved) = next.runtime.clients.iter_mut().find(|c| {
            c.provider == client.provider
                && (c.account.as_deref() == Some(account) || c.profile == client.profile)
        }) {
            *saved = client.clone();
        } else {
            next.runtime.clients.push(client.clone());
        }
        next.runtime
            .catalog
            .retain(|c| c.model.provider != provider || c.model.account != account);
        next.runtime.catalog.extend(catalog.clone());
        let previous = next.runtime.policy.clone();
        next.runtime
            .policy
            .models
            .retain(|p| p.model.provider != provider || p.model.account != account);
        for entry in catalog {
            next.runtime.policy.models.push(ModelPolicy {
                model: entry.model,
                allow_workspace_write: true,
                limits: Vec::new(),
            });
        }
        next.runtime.policy.retain_quota_limits(&previous);
        next.quota_overrides
            .entry(provider.into())
            .or_default()
            .entry(account.into())
            .or_default()
            .extend(overrides.clone());
        next.add_quota_limits(observations, max_percent);
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.runtime.edit_accounts(&next.runtime, None, |runtime| {
            let mut saved = next.clone();
            saved.runtime = runtime.clone();
            Self::write_settings(&self.directory, &saved)
        })?;
        self.sync_account_labels(&next)?;
        self.views.clear();
        self.replace_settings(next)?;
        self.fill_recommended_roles()?;
        Ok(json!({ "home": self.home(None)? }))
    }

    pub(super) fn bind_client(
        &self,
        mut client: Client,
        discovery: &app_core::providers::Discovery,
    ) -> Result<Client> {
        let account = discovery.account();
        ensure!(
            client.account.as_deref().is_none_or(|id| id == account),
            app_core::providers::AccountChanged(client.provider)
        );
        let provider_clients = self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.provider == client.provider);
        for saved in provider_clients {
            if saved.profile == client.profile {
                ensure!(
                    saved.account.as_deref().is_none_or(|id| id == account),
                    "This connection's account changed. Use Add Account to register a different account."
                );
                if client.label.is_none() {
                    client.label = saved.label.clone();
                }
            } else {
                ensure!(
                    saved.account.as_deref() != Some(account),
                    "This account is already registered. Sign in with a different account."
                );
                ensure!(
                    client.provider.properties().multiple_accounts,
                    "This provider does not support multiple registered accounts"
                );
            }
        }
        client.accept_discovery(discovery)?;
        if client.label.is_none() {
            // An added account is named by its sign-in, not "Existing".
            client.label = Some(match &client.profile {
                Some(_) => client
                    .account_email
                    .clone()
                    .unwrap_or_else(|| account.to_owned()),
                None => "Existing account".into(),
            });
        }
        Ok(client)
    }

    pub(super) fn accept_reconnection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        model_catalog: &mut app_core::providers::ModelCatalogDiagnostics,
    ) -> Result<()> {
        self.runtime.ensure_provider_idle(client.provider)?;
        self.store
            .observe_quota_metadata(discovery.observations())?;
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let catalog = discovery.capabilities();
        let client = self.bind_client(client, discovery)?;
        let provider = client.provider.identity().0;
        let account = discovery.account();
        let existing: Vec<_> = self
            .settings
            .runtime
            .catalog
            .iter()
            .filter(|m| m.model.provider == provider && m.model.account == account)
            .collect();
        ensure!(
            !catalog.is_empty()
                && catalog.iter().all(|m| existing
                    .iter()
                    .any(|old| old.model.account == m.model.account)),
            "The signed-in account differs. The existing connection is preserved. Check the account in Settings."
        );
        let mut next = self.settings.clone();
        if let Some(saved) = next
            .runtime
            .clients
            .iter_mut()
            .find(|c| c.provider == client.provider && c.account.as_deref() == Some(account))
        {
            *saved = client.clone();
        } else {
            next.runtime.clients.push(client.clone());
        }
        // Updating a runtime does not grant new spending or quota permissions.
        // Keep policies intact; expose only models that already have a policy.
        next.runtime
            .catalog
            .retain(|m| m.model.provider != provider || m.model.account != account);
        next.runtime.catalog.extend(catalog.into_iter().filter(|m| {
            let enabled = next
                .runtime
                .policy
                .models
                .iter()
                .any(|p| p.model == m.model);
            if !enabled {
                model_catalog
                    .excluded
                    .push(app_core::providers::ModelExclusion {
                        model: Some(m.model.model.clone()),
                        reason: app_core::providers::ModelExclusionReason::NotEnabledByPolicy,
                    });
            }
            enabled
        }));
        ensure!(
            next.runtime
                .catalog
                .iter()
                .any(|m| m.model.provider == provider && m.model.account == account),
            "No models support the saved usage limits. The existing connection is preserved."
        );
        if let Some(saved) = next
            .runtime
            .clients
            .iter_mut()
            .find(|c| c.provider == client.provider && c.account == client.account)
        {
            saved.model_catalog = Some(model_catalog.clone());
        }
        self.runtime.edit_accounts(&next.runtime, None, |runtime| {
            let mut saved = next.clone();
            saved.runtime = runtime.clone();
            Self::write_settings(&self.directory, &saved)
        })?;
        self.sync_account_labels(&next)?;
        self.replace_settings(next)?;
        self.fill_recommended_roles()?;
        Ok(())
    }

    /// The maintenance pass's last failure and the task copies' sizes.
    fn storage_value(&self) -> Result<Value> {
        let mut value = serde_json::to_value(
            self.maintenance
                .as_ref()
                .map(|m| m.status())
                .unwrap_or_default(),
        )?;
        value["task_copies"] = serde_json::to_value(self.task_copies.snapshot())?;
        Ok(value)
    }

    fn measure_task_copies(&self) -> Result<()> {
        let idle = self.runtime.idle_copies(idle_before()?)?;
        self.task_copies.measure(
            self.directory.join("tasks.workspaces"),
            idle,
            crate::bridge::storage_changed,
        );
        Ok(())
    }

    /// Each listed task still idle loses its copy; its branch stays, and
    /// running the task again recreates the copy. Then the sizes are measured
    /// again.
    fn clean_up_task_copies(&mut self, tasks: &[i64]) -> Result<Value> {
        let idle: BTreeSet<i64> = self
            .runtime
            .idle_copies(idle_before()?)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut removed = 0;
        for id in tasks.iter().filter(|id| idle.contains(id)) {
            match self.store.retire_git_workspace(*id) {
                Ok(true) => removed += 1,
                Ok(false) => {}
                Err(error) => {
                    app_core::diagnostic!("host", "kept task {id}'s copy: {error:#}");
                }
            }
        }
        self.measure_task_copies()?;
        Ok(json!({"removed": removed, "home": self.home(None)?}))
    }

    pub(super) fn fill_recommended_roles(&mut self) -> Result<()> {
        let recommendations = app_core::recommendations::calculate(
            &self.settings.runtime.clients,
            &self.settings.runtime.catalog,
        );
        self.store
            .fill_recommended_roles(&recommendations, &self.settings.runtime.catalog)
    }

    pub(super) fn begin_connection(
        &mut self,
        provider: Provider,
        account: Option<String>,
        executable: Option<PathBuf>,
        workspace: Option<PathBuf>,
        max_percent: f64,
        limits: BTreeMap<String, f64>,
    ) -> Result<Value> {
        // A refused request must not end a task's wait for its usage reset.
        let percentages = std::iter::once(&max_percent).chain(limits.values());
        for percent in percentages {
            ensure_percent(*percent)?;
        }
        let workspace = match workspace {
            Some(workspace) => workspace,
            None => {
                let path = self.directory.join("discovery");
                fs::create_dir_all(&path)?;
                path
            }
        };
        let workspace = workspace.canonicalize()?;
        ensure!(workspace.is_dir(), "Select a project folder");
        let saved = self.settings.runtime.clients.iter().find(|c| {
            c.provider == provider
                && match account.as_deref() {
                    Some(id) => c.account.as_deref() == Some(id),
                    None => c.profile.is_none(),
                }
        });
        ensure!(
            account.is_none() || saved.is_some(),
            "The registered account was not found"
        );
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        self.connection.start(
            crate::connections::Pending {
                provider,
                account: saved.and_then(|c| c.account.clone()),
                profile: saved.and_then(|c| c.profile.clone()),
                label: saved.and_then(|c| c.label.clone()),
                // Tasks run Bremen's copy. Tests connect fixture CLIs by path.
                executable: Some(match executable.filter(|_| cfg!(test)) {
                    Some(chosen) => chosen,
                    None => match (self.cli_copies.executable(provider), saved) {
                        (Some(copy), _) => copy,
                        (None, Some(saved)) if cfg!(test) => saved.executable.clone(),
                        (None, _) => bail!(
                            "Bremen is still installing {}. Try again when it finishes.",
                            provider.properties().cli_name
                        ),
                    },
                }),
                workspace,
                max_percent,
                limits,
                policy_revision: self.settings.runtime.policy.revision.clone(),
                preserve_policy: saved.is_some(),
                rehearsal: saved.and_then(|client| client.rehearsal.clone()),
            },
            self.directory.join("tasks.sqlite"),
        )?;
        self.home(None)
    }

    /// Start the CLI's sign-in for `account`, saved, or the CLI's default
    /// login when none is given.
    pub(super) fn sign_in(&mut self, provider: Provider, account: Option<String>) -> Result<Value> {
        let saved = self.settings.runtime.clients.iter().find(|c| {
            c.provider == provider
                && match account.as_deref() {
                    Some(id) => c.account.as_deref() == Some(id),
                    None => c.profile.is_none(),
                }
        });
        ensure!(
            account.is_none() || saved.is_some(),
            "The registered account was not found"
        );
        let client = match saved {
            Some(saved) => {
                let mut client = saved.clone();
                if let Some(executable) =
                    crate::connections::launcher(None, Some(saved.executable.clone()))
                {
                    client.executable = executable;
                }
                client
            }
            // A CLI with no saved account signs in through Bremen's copy, as
            // Connect checks it; the user may have no CLI of their own.
            None => Client::new(
                provider,
                self.cli_copies.executable(provider).with_context(|| {
                    format!(
                        "Bremen is still installing {}. Try again when it finishes.",
                        provider.properties().cli_name
                    )
                })?,
            ),
        };
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        self.sign_in.start(&client, &workspace)?;
        self.cli_logins.forget(provider);
        self.home(None)
    }

    /// A finished sign-in checks its account again, as I've signed in does.
    pub(super) fn finish_sign_in(&mut self) {
        let Some(signed_in) = self.sign_in.poll() else {
            return;
        };
        if let Some(profile) = signed_in
            .profile
            .clone()
            .filter(|_| signed_in.account.is_none())
        {
            if let Err(error) = self.connect_added_account(signed_in.provider, profile) {
                self.sign_in.fail(signed_in, &error);
            }
            return;
        }
        if let Err(error) = self.begin_connection(
            signed_in.provider,
            signed_in.account.clone(),
            None,
            None,
            100.0,
            BTreeMap::new(),
        ) {
            self.sign_in.fail(signed_in, &error);
        }
    }

    pub(super) fn finish_connection(&mut self) {
        let Some(result) = self.connection.take_finished() else {
            return;
        };
        // Only a failed discovery is a failed required check, not a refused
        // acceptance; the error passes through `and_then` unchanged.
        let check_failed = result.is_err();
        let mut connected_account = None;
        let mut version = None;
        let mut compatibility = None;
        let mut model_catalog = None;
        let previous_revision = self.settings.runtime.policy.revision.clone();
        let result = result.and_then(|connected| {
            ensure!(!self.connection.cancelled(), "Account connection cancelled");
            connected_account = Some(connected.discovery.account().to_owned());
            version = Some(connected.discovery.cli_version().to_owned());
            compatibility = Some(connected.discovery.compatibility());
            model_catalog = Some(connected.discovery.model_catalog().clone());
            ensure!(
                connected.pending.policy_revision == self.settings.runtime.policy.revision,
                "Usage or billing settings changed during verification."
            );
            if connected.pending.preserve_policy {
                let mut report = connected.discovery.model_catalog().clone();
                let result =
                    self.accept_reconnection(connected.client, &connected.discovery, &mut report);
                model_catalog = Some(report);
                result
            } else {
                self.accept_connection(
                    connected.client,
                    &connected.discovery,
                    connected.pending.max_percent,
                    &connected.pending.limits,
                )
                .map(drop)
            }
        });
        if result.is_ok() {
            self.connection
                .accepted_policy(&previous_revision, &self.settings.runtime.policy.revision);
            if let Some(account) = connected_account {
                self.connection.connected_account(&account);
            }
        }
        self.connection
            .finish(&result, version, compatibility, model_catalog);
        self.record_cli_connection(result.as_ref().err().filter(|_| check_failed));
        if let Err(error) = self.connection.start_next() {
            self.connection.finish(&Err(error), None, None, None);
        }
    }

    /// Change saved ceilings without rediscovery. Running tasks keep working
    /// and admit their next model call or command under the new limits.
    pub(super) fn set_limits(
        &mut self,
        provider: Provider,
        account: Option<&str>,
        limits: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        let provider = provider.identity().0;
        let mut next = self.settings.clone();
        let mut found = Vec::new();
        for model in &mut next.runtime.policy.models {
            if model.model.provider != provider || account.is_some_and(|a| model.model.account != a)
            {
                continue;
            }
            for limit in &mut model.limits {
                if let Some(value) = limits.get(&limit.window) {
                    ensure_percent(*value)?;
                    limit.max_percent = *value;
                    found.push(limit.window.clone());
                }
            }
        }
        ensure!(
            limits.keys().all(|window| found.contains(window)),
            "This account has not reported that usage window"
        );
        for model in &next.runtime.policy.models {
            if model.model.provider == provider && account.is_none_or(|a| model.model.account == a)
            {
                next.quota_overrides
                    .entry(provider.into())
                    .or_default()
                    .entry(model.model.account.clone())
                    .or_default()
                    .extend(limits.clone());
            }
        }
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.save_settings(&next)?;
        self.replace_settings(next)?;
        self.home(None)
    }

    /// Auto: the Lead alone, proposing the team for the user to approve.
    fn auto_crew(&self) -> Result<CrewSelection> {
        let lead = self.store.lead_role()?;
        ensure!(
            self.store.role_revision(lead)?.runnable(),
            "Connect Claude or Codex to configure the Lead model"
        );
        Ok(CrewSelection::Auto { lead })
    }

    pub(super) fn create_task(
        &mut self,
        project: Option<PathBuf>,
        base: String,
        request: String,
        selection: CrewSelection,
    ) -> Result<Value> {
        ensure!(
            !request.trim().is_empty() && request.len() <= 16 * 1024,
            "Enter a task request of 1–16,384 bytes"
        );
        ensure!(base.len() <= 1024, "The starting branch name is too long");
        ensure!(
            self.creation.as_ref().is_none_or(|c| c.response.is_some()),
            "Workspace creation is in progress"
        );
        if let CrewSelection::Saved { crew } = &selection {
            let selected = self
                .store
                .saved_crews()?
                .into_iter()
                .find(|t| t.reference == *crew)
                .context("The team configuration changed. Select it again.")?;
            let role = selected
                .config
                .orchestrator
                .as_deref()
                .context("Select the team's orchestration role")?;
            flow::ModelRequest::configured(
                &selected,
                role,
                None,
                (&request).into(),
                "New user task".into(),
            )?;
        }
        let project = if let Some(project) = project {
            let project = project.canonicalize()?;
            ensure!(project.is_dir(), "Select a project folder");
            ensure!(
                !self.internal_workspace(&project),
                "Choose No folder instead of a folder inside Bremen's data"
            );
            self.remember_project(&project)?;
            Some(project)
        } else {
            None
        };
        let creation = self.creation.insert(crate::task_creation::Creation::start(
            self.directory.join("tasks.sqlite"),
            project,
            base,
            request,
            selection,
            self.settings.task_execution.clone(),
        )?);
        Ok(
            json!({"operation_id": creation.id, "state": "preparing", "progress": creation.control.snapshot()}),
        )
    }

    /// The folder a task was just started in leads the recent projects.
    fn remember_project(&mut self, project: &Path) -> Result<()> {
        if self.settings.projects.first().map(PathBuf::as_path) == Some(project) {
            return Ok(());
        }
        let mut next = self.settings.clone();
        next.projects.retain(|p| p != project);
        next.projects.insert(0, project.to_path_buf());
        next.projects.truncate(RECENT_PROJECTS);
        self.save_settings(&next)?;
        self.replace_settings(next)
    }

    pub(super) fn activate_created(
        &mut self,
        task: Task,
        start: Option<GitStart>,
        project: Option<&Path>,
    ) -> Result<Value> {
        if let Some(project) = project {
            self.update_project_preferences(project, |preferences| preferences.hidden = false)?;
        }
        if self.store.workflow(task.id)?.is_none() {
            self.prepare(task.id).with_context(|| {
                format!(
                    "Task {} was saved, but execution preparation failed",
                    task.id
                )
            })?;
        }
        self.open_task(task.id)?;
        // Sending a new request runs it. A failed start keeps the saved task;
        // reopening a task never runs it.
        let run_error = self.run_current(task.id).err().map(|e| format!("{e:#}"));
        Ok(
            json!({ "task_id": task.id, "view": self.current(task.id, None, None)?,
            "home": self.home(None)?, "run_error": run_error, "git_start": start }),
        )
    }

    pub(super) fn stop_creation(&mut self, id: &str) -> Result<Value> {
        let creation = self
            .creation
            .as_mut()
            .filter(|c| c.id == id)
            .context("Check the workspace creation request again")?;
        ensure!(
            creation.response.is_none(),
            "This creation request has already finished"
        );
        ensure!(!creation.cancelled, "A stop has already been requested");
        creation.cancelled = true;
        creation.control.cancel();
        self.poll_creation(id)
    }

    pub(super) fn poll_creation(&mut self, id: &str) -> Result<Value> {
        self.finish_creation(id, false)
    }

    pub(super) fn finish_creation(&mut self, id: &str, wait: bool) -> Result<Value> {
        let creation = self
            .creation
            .as_ref()
            .filter(|c| c.id == id)
            .context("Check the workspace creation request again")?;
        if let Some(response) = &creation.response {
            return Ok(response.clone());
        }
        if !wait && !creation.finished() {
            return Ok(
                json!({"operation_id": id, "state": if creation.cancelled { "stopping" } else { "creating" }, "progress": creation.control.snapshot()}),
            );
        }
        let mut creation = self
            .creation
            .take()
            .expect("The matching workspace creation was checked above");
        let outcome = creation.join();
        let snapshot = creation.control.snapshot();
        let retained_task_id = outcome
            .as_ref()
            .ok()
            .map(|(t, _)| t.id)
            .or(snapshot.task_id);
        let result = (|| -> Result<Value> {
            if creation.cancelled {
                if let Some(task_id) = retained_task_id.filter(|_| !creation.retains_task) {
                    self.store.trash_task(task_id)?;
                }
                Ok(
                    json!({"operation_id": id, "state": "cancelled", "retained_task_id": retained_task_id}),
                )
            } else {
                // A task kept after a failed checkout gets its attachments now:
                // Try Again knows only the task, and its first turn reads them.
                // The checkout's error, if any, is the one to report.
                let claimed = retained_task_id
                    .map(|task| {
                        self.store
                            .claim_initial_attachments(task, &creation.attachments)
                    })
                    .transpose();
                let (task, start) = outcome?;
                claimed?;
                Ok(
                    json!({"operation_id": id, "state": "ready", "result": self.activate_created(task, start, creation.project.as_deref())?}),
                )
            }
        })();
        let response = match result {
            Ok(value) => value,
            // The snapshot's stage is where creation stopped; a host failure
            // after the worker finished is in start_lead.
            Err(error) => json!({
                "operation_id": id, "state": "failed", "error": format!("{error:#}"),
                "git_error": app_core::GitCommandError::text(&error),
                "git_failure": app_core::GitCommandError::failure(&error),
                "retained_task_id": retained_task_id, "progress": snapshot,
            }),
        };
        creation.response = Some(response.clone());
        self.creation = Some(creation);
        Ok(response)
    }

    pub(super) fn ensure_creation_released(&self, task_id: i64) -> Result<()> {
        // Read after commit before inspecting the reservation that the worker
        // records before commit; an unpublished task cannot pass this check.
        self.store.task(task_id)?;
        ensure!(
            self.creation.as_ref().is_none_or(|creation| {
                let progress = creation.control.snapshot();
                progress.task_id != Some(task_id) || creation.response.is_some()
            }),
            "Check the workspace creation result first"
        );
        Ok(())
    }

    pub(super) fn prepare(&mut self, task_id: i64) -> Result<()> {
        self.ensure_creation_released(task_id)?;
        let task = self.store.task(task_id)?;
        ensure!(
            self.store.workflow(task_id)?.is_none(),
            "This task is already prepared for execution"
        );
        let crew = self
            .store
            .crew_revision(task.crew.context("The task has no team")?)?;
        let role = crew
            .config
            .orchestrator
            .as_deref()
            .context("Select the team's orchestration role")?;
        let bootstrap = flow::ModelRequest::configured(
            &crew,
            role,
            None,
            task.request,
            "Prepared the task with the user's selected team".into(),
        )?;
        self.store.start_workflow(task_id, bootstrap)?;
        Ok(())
    }

    pub(super) fn open_task(&mut self, task_id: i64) -> Result<Value> {
        self.ensure_creation_released(task_id)?;
        ensure!(
            !self.store.task_archived(task_id)?,
            "Restore the task from Archive before opening it"
        );
        if let Some(question) = self.store.limit_question(task_id)? {
            let models = self
                .settings
                .runtime
                .catalog
                .iter()
                .filter(|c| c.model != question.model);
            if question.models.iter().ne(models) {
                let revision = self
                    .store
                    .workflow(task_id)?
                    .context("The task execution record was not found")?
                    .revision;
                self.store.refresh_limit_models(
                    task_id,
                    revision,
                    &self.settings.runtime.catalog,
                )?;
            }
        }
        let controller = self.runtime.open_task(task_id)?;
        self.close_view(task_id);
        self.views.push((task_id, controller));
        self.current(task_id, None, None)
    }

    pub(super) fn close_view(&mut self, task_id: i64) {
        self.views.retain(|(id, _)| *id != task_id);
    }

    fn view(&self, task_id: i64) -> Result<&TaskController> {
        self.views
            .iter()
            .find(|(id, _)| *id == task_id)
            .map(|(_, controller)| controller)
            .context(VIEW_CLOSED)
    }

    /// Remove a task's clean worktree after the task was archived or trashed.
    /// That request has already succeeded, so a worktree that cannot be
    /// removed stays in place, goes to the diagnostics log and does not turn
    /// it into a failure. Maintenance tries again later: purge for Trash,
    /// `storage::Retirements` for Archive.
    fn retire_worktree(&mut self, task_id: i64) {
        if let Err(error) = self.store.retire_git_workspace(task_id) {
            app_core::diagnostic!(
                "git",
                "task {task_id}: could not remove the worktree: {error:#}"
            );
        }
    }

    fn project_info(&self, project: &Path) -> Result<Value> {
        let git = self.store.git_source_summary(project)?;
        let setup = match git {
            Some(_) => None,
            None => Some(self.store.git_setup_preview(project)?),
        };
        Ok(json!({ "git": git, "setup": setup }))
    }

    pub(super) fn run_current(&mut self, task_id: i64) -> Result<()> {
        let controller = view_mut(&mut self.views, task_id)?;
        let snapshot = controller.snapshot()?;
        controller.apply(interactive::Action::Run {
            session: snapshot.session,
            revision: snapshot.revision,
            workflow_revision: snapshot.workflow_revision,
        })
    }

    pub(super) fn current(
        &self,
        task_id: i64,
        since_revision: Option<i64>,
        known_report: Option<i64>,
    ) -> Result<Value> {
        let control = self.view(task_id)?.snapshot()?;
        self.store
            .thread_runtime(task_id, control.running, control.question.as_deref())?;
        let (report_revision, report) = self.store.report_update(task_id, known_report)?;
        let report = report
            .as_ref()
            .map(app_core::TaskReport::display_value)
            .transpose()?;
        // The result card's test and review rows, read only while the task
        // does no work, when the card shows.
        let checks = if control.running {
            None
        } else {
            Some(self.store.result_checks(task_id)?)
        };
        let thread = match since_revision {
            Some(revision) => serde_json::to_value(self.store.thread_changes(task_id, revision)?)?,
            None => serde_json::to_value(self.store.thread_open(task_id, 40)?)?,
        };
        Ok(
            json!({ "control": control, "report": report, "report_revision": report_revision,
            "workspace": self.store.workspace_location(task_id)?,
            "workspace_restore": self.store.workspace_restore_status(task_id)?,
            "blocking_problems": self.store.blocking_problems(task_id)?,
            "result_checks": checks,
            "storage": self.storage_value()?, "thread": thread }),
        )
    }

    /// Open PR commits and pushes only while the task does no work and no
    /// other push of it runs.
    fn ensure_idle_for_pull_request(&self, task_id: i64) -> Result<()> {
        let snapshot = self.view(task_id)?.snapshot()?;
        ensure!(
            !snapshot.running && snapshot.pending.is_none() && snapshot.recovery.is_none(),
            "Open PR when the task finishes its turn"
        );
        ensure!(
            !self.pull_requests.working(task_id),
            "Bremen is already opening this task's PR"
        );
        Ok(())
    }

    pub(super) fn check_view(&self, task_id: i64, session: &str) -> Result<()> {
        ensure!(
            self.view(task_id)?.session() == session,
            "The task view changed. Reload it."
        );
        Ok(())
    }

    pub(crate) fn dispatch(&mut self, request: Request) -> Result<Value> {
        if matches!(request, Request::ShutdownStatus {}) {
            return Ok(json!({
                "running_tasks": self.runtime.shutdown_task_count()?,
                "creating_task": self.creation.as_ref().is_some_and(|c| c.response.is_none()),
                "connecting": self.connection.busy() || self.sign_in.busy(),
            }));
        }
        if matches!(request, Request::Shutdown {}) {
            self.closing = true;
            self.runtime.request_stop();
            if let Some(policy) = self.runtime.metadata_policy() {
                policy.close();
            }
            if let Some(maintenance) = &self.maintenance {
                maintenance.request_stop();
            }
            let creation_task = match &mut self.creation {
                Some(creation) => creation.stop(),
                None => Ok(None),
            };
            // Stop existing executions even if creation termination is uncertain.
            // A current-folder creation may share their workspace, so defer its
            // trash transition until cancellation has been durably saved.
            let runtime_stopped = self.runtime.shutdown();
            let connection_stopped = self.connection.stop();
            let sign_in_stopped = self.sign_in.stop();
            self.cli_checks.stop();
            self.cli_copies.stop();
            let task_id = creation_task?;
            runtime_stopped?;
            connection_stopped?;
            sign_in_stopped?;
            if let Some(task_id) = task_id {
                self.store.trash_task(task_id)?;
            }
            self.creation = None;
            self.views.clear();
            self.maintenance.take();
            return Ok(json!({ "stopped": true }));
        }
        ensure!(
            !self.closing,
            "App shutdown is in progress. Try shutting down again."
        );
        // Cleanup must remain reachable even if a metadata writer poisoned the
        // policy. Ordinary requests still reject that state.
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        self.finish_connection();
        self.finish_sign_in();
        // A copy that cannot be tended now is tended at the next request.
        if let Err(error) = self.tend_cli_copies() {
            app_core::diagnostic!("cli copy", "could not tend CLI copies: {error:#}");
        }

        // A failed account cleanup or settings save must not prevent observing
        // or stopping an existing worker. These requests cannot start a new
        // task execution; responses only control work that was already
        // admitted. Check results and emails wait for the next other request.
        if !matches!(
            request,
            Request::OpenTask { .. }
                | Request::CloseView { .. }
                | Request::Poll { .. }
                | Request::ThreadEarlier { .. }
                | Request::ThreadLater { .. }
                | Request::ThreadAround { .. }
                | Request::ThreadFind { .. }
                | Request::ThreadMarkdown { .. }
                | Request::ThreadCall { .. }
                | Request::Detach {}
                | Request::Action {
                    action: interactive::Action::Cancel { .. }
                        | interactive::Action::Recover { .. }
                        | interactive::Action::Respond { .. },
                    ..
                }
        ) {
            self.finish_cli_checks()?;
            self.finish_usage_refresh()?;
            self.finish_account_removal()?;
        }
        match request {
            Request::Open { .. }
            | Request::StartEmpty { .. }
            | Request::ShutdownStatus {}
            | Request::Shutdown {} => {
                bail!("The app is already open")
            }
            Request::Home { before } => self.home(before),
            Request::SetTaskExtensions { enabled } => {
                let mut next = self.settings.clone();
                next.task_execution.inherit_cli_extensions = enabled;
                self.save_settings(&next)?;
                self.replace_settings(next)?;
                self.home(None)
            }
            Request::SetCliAutoUpdate { enabled } => {
                self.set_cli_auto_update(enabled)?;
                self.home(None)
            }
            Request::CancelCliDownload { provider } => {
                self.cli_copies.cancel(provider);
                self.home(None)
            }
            Request::RetryCliDownload { provider } => {
                self.retry_cli_copy(provider);
                self.home(None)
            }
            Request::UpdateCli { provider } => {
                self.cli_copies.request(provider);
                self.tend_cli_copies()?;
                self.home(None)
            }
            Request::SetNotifications { notifications } => {
                let mut next = self.settings.clone();
                next.notifications = notifications;
                self.save_settings(&next)?;
                self.replace_settings(next)?;
                self.home(None)
            }
            Request::RelocateProject { project, to } => {
                self.relocate_project(&project, &to)?;
                self.home(None)
            }
            Request::RemoveProject { project } => {
                self.remove_project(&project)?;
                self.home(None)
            }
            Request::Storage {} => self.storage_value(),
            Request::Trash { before } => {
                Ok(json!({"tasks": self.store.trashed_tasks(before, 50)?}))
            }
            Request::ChatSettings { task_id } => {
                Ok(serde_json::to_value(self.store.chat_settings(task_id)?)?)
            }
            Request::SetChatModel {
                task_id,
                session,
                revision,
                model,
                effort,
            } => {
                self.check_view(task_id, &session)?;
                let snapshot = self.view(task_id)?.snapshot()?;
                ensure!(
                    !snapshot.running && snapshot.pending.is_none() && snapshot.recovery.is_none(),
                    "Finish or stop the chat turn before changing its model"
                );
                let effort = effort
                    .or_else(|| {
                        self.settings
                            .runtime
                            .catalog
                            .iter()
                            .find(|c| c.model == model)
                            .and_then(app_core::recommendations::default_effort)
                    })
                    .context("The CLI did not provide a supported default effort for this model")?;
                Ok(serde_json::to_value(self.store.set_chat_model(
                    task_id,
                    revision,
                    model,
                    effort,
                    &self.settings.runtime.catalog,
                )?)?)
            }
            Request::SetTaskRoleModel {
                task_id,
                session,
                role,
                model,
                effort,
            } => {
                self.check_view(task_id, &session)?;
                let effort = effort
                    .or_else(|| {
                        self.settings
                            .runtime
                            .catalog
                            .iter()
                            .find(|c| c.model == model)
                            .and_then(app_core::recommendations::default_effort)
                    })
                    .context("The CLI did not provide a supported default effort for this model")?;
                self.store.set_task_role_model(
                    task_id,
                    &role,
                    model,
                    effort,
                    &self.settings.runtime.catalog,
                )?;
                Ok(serde_json::Value::Null)
            }
            Request::PromoteChat {
                task_id,
                session,
                revision,
                project,
                base,
            } => {
                self.check_view(task_id, &session)?;
                let snapshot = self.view(task_id)?.snapshot()?;
                ensure!(
                    !snapshot.running
                        && snapshot.pending.is_none()
                        && snapshot.recovery.is_none()
                        && snapshot.workflow_revision == revision,
                    "Finish the chat turn and reload it before making it a task"
                );
                let selection = self.auto_crew()?;
                // Handing over in place checks this inside its own transaction.
                let Some(project) = project else {
                    self.store.hand_to_team(task_id, revision, &selection)?;
                    self.runtime.close_task_execution(task_id)?;
                    self.close_view(task_id);
                    let task = self.store.task(task_id)?;
                    return self.activate_created(task, None, None);
                };
                ensure!(
                    self.store.is_standalone_chat(task_id)?,
                    "A team already works on this task"
                );
                ensure!(
                    self.store.git_workspace(task_id)?.is_none(),
                    "This task already works in a Git folder"
                );
                let project = project.canonicalize()?;
                let control = app_core::GitCreationControl::new(crate::bridge::changed);
                let start = self
                    .store
                    .git_task_start(&project, &base, &control)?
                    .context("Choose a Git repository folder")?;
                self.remember_project(&project)?;
                self.runtime.close_task(task_id)?;
                self.close_view(task_id);
                let task = self
                    .store
                    .promote_chat_to_git_task(task_id, &project, &start, &selection, &control)?;
                self.activate_created(task, Some(start), Some(&project))
            }
            Request::NewTask {
                project,
                base,
                who,
                request,
                attachments,
            } => {
                if let Some(project) = &project {
                    self.store
                        .git_source_summary(project)?
                        .context("Choose a Git repository folder")?;
                }
                let selection = match who {
                    Who::Auto => self.auto_crew()?,
                    Who::Team { id } => CrewSelection::Saved {
                        crew: self
                            .store
                            .saved_crews()?
                            .into_iter()
                            .find(|c| c.reference.id == id)
                            .context("Select a saved team")?
                            .reference,
                    },
                    Who::Role { id } => {
                        let role = self
                            .store
                            .roles()?
                            .into_iter()
                            .find(|r| r.reference.id == id)
                            .context("Select a saved role")?;
                        ensure!(
                            role.runnable(),
                            "Choose a model for {} in Teams",
                            role.definition.name
                        );
                        CrewSelection::Role {
                            role: role.reference,
                        }
                    }
                };
                self.store.attachment_input(None, &attachments)?;
                let mut next = self.settings.clone();
                next.new_task_defaults = NewTaskDefaults {
                    who: Some(who),
                    team_id: None,
                    project: project.clone(),
                };
                if let Some(folder) = project
                    .as_deref()
                    .filter(|path| !self.internal_workspace(path))
                {
                    next.project_preferences
                        .entry(folder.into())
                        .or_default()
                        .who = Some(who);
                }
                self.save_settings(&next)?;
                self.replace_settings(next)?;
                let response = self.create_task(project, base, request, selection)?;
                if let Some(creation) = &mut self.creation {
                    creation.attachments = attachments;
                }
                Ok(response)
            }
            Request::ImportAttachment {
                source,
                task_id,
                draft_id,
            } => Ok(serde_json::to_value(self.store.import_attachment(
                &source,
                task_id,
                draft_id.as_deref(),
            )?)?),
            Request::DiscardDraftAttachment { id, draft_id } => {
                // The page may start another draft while a task it sent is
                // still being created; that task claims the file when it ends.
                ensure!(
                    !self
                        .creation
                        .as_ref()
                        .is_some_and(|c| c.response.is_none() && c.attachments.contains(&id)),
                    "The attachment belongs to a task being created"
                );
                self.store.discard_draft_attachment(&id, &draft_id)?;
                Ok(json!({}))
            }
            Request::AttachmentInput { task_id, ids } => {
                Ok(json!({"text":self.store.attachment_input(task_id,&ids)?}))
            }
            Request::TaskPlan { task_id } => {
                Ok(serde_json::to_value(self.store.task_plan(task_id)?)?)
            }
            Request::WorkspaceRetryInfo { task_id } => Ok(serde_json::to_value(
                self.store.workspace_retry_info(task_id)?,
            )?),
            Request::RetryWorkspace { task_id, token } => {
                self.runtime.ensure_task_idle(task_id)?;
                ensure!(
                    self.creation.as_ref().is_none_or(|c| c.response.is_some()),
                    "Wait for workspace creation to finish"
                );
                let preview = self
                    .store
                    .workspace_retry_info(task_id)?
                    .retry
                    .context("This worktree no longer needs a retry")?;
                ensure!(
                    preview.token == token,
                    "The worktree retry changed. Review it again."
                );
                self.runtime.close_task(task_id)?;
                self.close_view(task_id);
                let source = self
                    .store
                    .git_workspace(task_id)?
                    .context("The worktree record is missing")?
                    .source;
                let creation = crate::task_creation::Creation::retry(
                    self.directory.join("tasks.sqlite"),
                    task_id,
                    token,
                    source,
                )?;
                let reply = json!({"operation_id":creation.id,"state":"preparing","progress":creation.control.snapshot()});
                self.creation = Some(creation);
                Ok(reply)
            }
            Request::TaskServers { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(json!({"servers":self.runtime.task_servers(task_id)?}))
            }
            Request::TerminalOpen {
                task_id,
                session,
                columns,
                rows,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.runtime.open_terminal(task_id, columns, rows)?,
                )?)
            }
            Request::TerminalClose {
                task_id,
                session,
                terminal_id,
            } => {
                self.check_view(task_id, &session)?;
                self.runtime.stop_terminal(task_id, &terminal_id)?;
                Ok(json!({"closed": true}))
            }
            Request::TerminalRead {
                task_id,
                session,
                terminal_id,
                offset,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(self.runtime.read_terminal(
                    task_id,
                    &terminal_id,
                    offset,
                )?)?)
            }
            Request::TerminalWrite {
                task_id,
                session,
                terminal_id,
                bytes,
            } => {
                self.check_view(task_id, &session)?;
                Ok(json!({"written": self.runtime.write_terminal(task_id, &terminal_id, bytes)?}))
            }
            Request::TerminalResize {
                task_id,
                session,
                terminal_id,
                columns,
                rows,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(self.runtime.resize_terminal(
                    task_id,
                    &terminal_id,
                    columns,
                    rows,
                )?)?)
            }
            Request::TerminalRestart {
                task_id,
                session,
                terminal_id,
                columns,
                rows,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(self.runtime.restart_terminal(
                    task_id,
                    &terminal_id,
                    columns,
                    rows,
                )?)?)
            }
            Request::StopServer {
                task_id,
                session,
                reference,
            } => {
                self.check_view(task_id, &session)?;
                self.runtime.stop_server(task_id, &reference)?;
                Ok(json!({"servers":self.runtime.task_servers(task_id)?}))
            }
            Request::RenameTask { task_id, title } => {
                self.store.rename_task(task_id, &title)?;
                self.home(None)
            }
            Request::ArchiveTask { task_id, archived } => {
                self.ensure_creation_released(task_id)?;
                if archived {
                    self.runtime.close_task(task_id)?;
                    self.close_view(task_id);
                }
                self.store.set_task_archived(task_id, archived)?;
                if archived {
                    self.retire_worktree(task_id);
                }
                self.home(None)
            }
            Request::Archive {} => Ok(json!({
                "tasks": self.runtime.archived()?,
                "archived_ms": self.store.archived_times()?,
            })),
            Request::TrashTask { task_id } => {
                self.ensure_creation_released(task_id)?;
                self.store.ensure_trash_allowed(task_id)?;
                self.runtime.close_task(task_id)?;
                self.close_view(task_id);
                self.store.trash_task(task_id)?;
                self.retire_worktree(task_id);
                self.home(None)
            }
            Request::RestoreTask { task_id } => {
                self.store.restore_task(task_id)?;
                self.home(None)
            }
            Request::DeleteTrashed { task_id } => {
                self.store.expire_trashed(task_id)?;
                if let Some(maintenance) = &self.maintenance {
                    maintenance.wake();
                }
                Ok(json!({"tasks": self.store.trashed_tasks(None, 50)?}))
            }
            Request::ThreadEarlier {
                task_id,
                before_ordinal,
                count,
            } => Ok(serde_json::to_value(match before_ordinal {
                Some(before) => self.store.thread_earlier(task_id, before, count)?,
                None => self.store.thread_open(task_id, count)?,
            })?),
            Request::ThreadLater {
                task_id,
                after_ordinal,
                count,
            } => Ok(serde_json::to_value(self.store.thread_later(
                task_id,
                after_ordinal,
                count,
            )?)?),
            Request::ThreadAround {
                task_id,
                ordinal,
                count,
            } => Ok(serde_json::to_value(
                self.store.thread_around(task_id, ordinal, count)?,
            )?),
            Request::ThreadMarkdown { task_id, lead_name } => Ok(serde_json::json!({
                "markdown": self.store.thread_markdown(task_id, &lead_name)?,
            })),
            Request::ThreadFind { task_id, query } => Ok(serde_json::json!({
                "matches": self.store.thread_find(task_id, &query)?,
            })),
            Request::ThreadCall {
                task_id,
                attempt_id,
            } => Ok(serde_json::json!({
                "ordinal": self.store.thread_call(task_id, attempt_id)?,
            })),

            #[cfg(test)]
            Request::Connect {
                client,
                workspace,
                max_percent,
                limits,
            } => self.connect(client, workspace.as_deref(), max_percent, &limits),
            Request::BeginConnection {
                provider,
                account,
                executable,
                workspace,
                max_percent,
                limits,
            } => self.begin_connection(
                provider,
                account,
                executable,
                workspace,
                max_percent,
                limits,
            ),
            Request::CancelConnection { provider } => {
                self.connection.cancel_provider(provider);
                self.home(None)
            }
            Request::SignIn { provider, account } => self.sign_in(provider, account),
            Request::CancelSignIn { provider } => {
                self.sign_in.cancel(provider)?;
                self.home(None)
            }
            Request::MeasureTaskCopies {} => {
                self.measure_task_copies()?;
                self.home(None)
            }
            Request::CleanUpTaskCopies { tasks } => self.clean_up_task_copies(&tasks),
            Request::Diagnostics {} => Ok(json!({"text": self.diagnostics_report()?})),
            Request::AddAccount { provider } => self.add_account(provider),
            Request::SetDefaultAccount { provider, account } => {
                self.set_default_account(&provider, &account)
            }
            Request::RemoveAccount {
                provider,
                account,
                profile,
                confirmed_uses,
            } => self.remove_account(
                provider,
                account.as_deref(),
                profile.as_deref(),
                confirmed_uses.as_deref(),
            ),
            Request::RefreshUsage { provider, account } => {
                let client = self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| {
                        c.provider.identity().0 == provider
                            && c.account.as_deref() == Some(&account)
                    })
                    .cloned()
                    .context("Connect a provider first")?;
                let workspace = self.directory.join("discovery");
                fs::create_dir_all(&workspace)?;
                self.usage_refresh.start(
                    (provider, account),
                    client,
                    self.directory.join("tasks.sqlite"),
                    workspace,
                    self.runtime.metadata_policy(),
                );
                self.home(None)
            }
            Request::SetLimits {
                provider,
                account,
                limits,
            } => self.set_limits(provider, account.as_deref(), &limits),
            Request::ProjectInfo { project } => self.project_info(&project),
            Request::FolderHeads { paths } => {
                ensure!(
                    paths.iter().all(|path| path.is_absolute()),
                    "folder paths must be absolute"
                );
                Ok(serde_json::to_value(
                    paths
                        .iter()
                        .filter_map(|path| app_core::folder_head(path))
                        .collect::<Vec<_>>(),
                )?)
            }
            Request::SetUpGit { project } => {
                self.store.set_up_git(&project)?;
                self.project_info(&project)
            }
            Request::WorkspaceFiles { path } => {
                ensure!(path.is_absolute(), "workspace path must be absolute");
                Ok(serde_json::to_value(app_core::WorkspaceFiles::read(
                    &path,
                )?)?)
            }
            Request::Crews {} => self.crews(),
            Request::RecordBook {} => Ok(serde_json::to_value(self.store.record_book()?)?),
            Request::TeamRepoFiles { team } => {
                Ok(serde_json::to_value(self.store.team_repo_files(team)?)?)
            }
            Request::CreateRole { definition } => Ok(serde_json::to_value(
                self.store
                    .create_role(definition, &self.settings.runtime.catalog)?,
            )?),
            Request::UpdateRole {
                expected,
                definition,
            } => Ok(serde_json::to_value(self.store.update_role(
                expected,
                definition,
                &self.settings.runtime.catalog,
            )?)?),
            Request::ResetRole { expected } => {
                let built_in = self
                    .store
                    .role_revision(expected)?
                    .built_in
                    .context("This role has no built-in default")?;
                let mut definition = RoleDefinition::defaults()?
                    .into_iter()
                    .find(|role| role.name == built_in)
                    .context("This role has no built-in default")?;
                let recommendations = app_core::recommendations::calculate(
                    &self.settings.runtime.clients,
                    &self.settings.runtime.catalog,
                );
                if let Some(choice) = recommendations.for_role(&definition.name) {
                    definition.model = choice.model.clone();
                    definition.effort = choice.effort.clone();
                }
                Ok(serde_json::to_value(
                    self.store.update_role_recommendation(
                        expected,
                        definition,
                        &self.settings.runtime.catalog,
                    )?,
                )?)
            }
            Request::DeleteRole { expected } => {
                self.store.delete_role(expected)?;
                self.crews()
            }
            Request::DeleteCrew { expected } => {
                self.store.delete_crew(expected)?;
                self.crews()
            }
            Request::UpdateCrewRoles {
                expected,
                bindings,
                planner,
            } => self
                .store
                .update_crew_roles(expected, &bindings, planner)?
                .crew_display_value(),
            Request::CreateCrewFromRoles {
                name,
                bindings,
                planner,
            } => {
                ensure!(name.len() <= 256, "Enter a team name within 256 bytes");
                self.store
                    .create_crew_from_roles(name, &bindings, planner)?
                    .crew_display_value()
            }
            Request::TaskExecution { task_id, session } => {
                self.check_view(task_id, &session)?;
                let mut value = self.store.task_crew_revision(task_id)?.display_value()?;
                value["saved_as"] = json!(self.store.task_saved_team(task_id)?);
                value["model_sources"] = json!(self.store.task_model_sources(task_id)?);
                Ok(value)
            }
            Request::CopyCrew { source, name } => {
                ensure!(name.len() <= 256, "Enter a team name within 256 bytes");
                self.store.copy_crew(source, name)?;
                self.home(None)
            }
            Request::TaskRecaps { task_ids } => {
                ensure!(task_ids.len() <= 20, "Ask for at most 20 tasks");
                Ok(json!(self.store.task_recaps(&task_ids)?))
            }
            Request::SaveTaskTeam { task_id, name } => {
                ensure!(name.len() <= 256, "Enter a team name within 256 bytes");
                self.store.save_task_team(task_id, name)?;
                self.home(None)
            }
            Request::SetCrewRole {
                expected,
                role,
                custom,
            } => self
                .store
                .set_crew_role_override(expected, role, custom, &self.settings.runtime.catalog)?
                .crew_display_value(),
            Request::PollTaskCreation { operation_id } => self.poll_creation(&operation_id),
            Request::CancelTaskCreation { operation_id } => self.stop_creation(&operation_id),
            Request::PrepareTask { task_id } => {
                self.prepare(task_id)?;
                self.open_task(task_id)
            }
            Request::OpenTask { task_id } => self.open_task(task_id),
            Request::CloseView { task_id } => {
                self.close_view(task_id);
                Ok(json!({ "closed": true }))
            }
            Request::Detach {} => {
                self.views.clear();
                Ok(json!({ "detached": true }))
            }
            Request::Poll {
                task_id,
                session,
                since_revision,
                report_revision,
            } => {
                self.check_view(task_id, &session)?;
                self.current(task_id, since_revision, report_revision)
            }
            Request::Action { task_id, action } => {
                // Stopping and answering stay open; new work waits for the push.
                ensure!(
                    matches!(
                        action,
                        interactive::Action::Cancel { .. }
                            | interactive::Action::Recover { .. }
                            | interactive::Action::Respond { .. }
                    ) || !self.pull_requests.working(task_id),
                    "Bremen is opening the PR. Try again when it finishes."
                );
                let controller = view_mut(&mut self.views, task_id)?;
                self.runtime.apply(controller, action)?;
                Ok(json!({ "control": controller.snapshot()? }))
            }
            Request::Reference {
                task_id,
                session,
                reference,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.reader.reference(task_id, &reference)?,
                )?)
            }
            Request::AttemptSnapshots {
                task_id,
                session,
                attempt_id,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.attempt_snapshots(task_id, attempt_id)?,
                )?)
            }
            Request::AttemptDiff {
                task_id,
                session,
                attempt_id,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.attempt_diff(task_id, attempt_id)?,
                )?)
            }
            Request::LineOwners {
                task_id,
                session,
                path,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.line_owners(task_id, &path)?,
                )?)
            }
            Request::PullRequestPlan { task_id, session } => {
                self.check_view(task_id, &session)?;
                self.ensure_idle_for_pull_request(task_id)?;
                Ok(serde_json::to_value(self.store.pull_request_plan(
                    task_id,
                    &app_core::PullRequestTools::user(),
                )?)?)
            }
            Request::PullRequestOpen {
                task_id,
                session,
                plan,
                title,
            } => {
                self.check_view(task_id, &session)?;
                self.ensure_idle_for_pull_request(task_id)?;
                let tools = app_core::PullRequestTools::user();
                let plan = self
                    .store
                    .commit_for_pull_request(task_id, &plan, &title, &tools)?;
                let directory = self
                    .store
                    .git_workspace(task_id)?
                    .context("This task has no Git worktree")?
                    .directory;
                let job = self.pull_requests.start(
                    task_id,
                    self.directory.join("tasks.sqlite"),
                    directory,
                    plan,
                    title,
                    tools,
                );
                Ok(json!({ "job": job }))
            }
            Request::Diff { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.workspace_changes(task_id)?,
                )?)
            }
            Request::MergePlan { task_id, session } => {
                self.check_view(task_id, &session)?;
                if self.ensure_idle_for_pull_request(task_id).is_err() {
                    return Ok(Value::Null);
                }
                Ok(serde_json::to_value(self.store.merge_plan(
                    task_id,
                    &app_core::PullRequestTools::user(),
                )?)?)
            }
            Request::MergeIntoMain {
                task_id,
                session,
                plan,
                title,
            } => {
                self.check_view(task_id, &session)?;
                self.ensure_idle_for_pull_request(task_id)?;
                let outcome = self.store.merge_into_base(
                    task_id,
                    &plan,
                    &title,
                    &app_core::PullRequestTools::user(),
                )?;
                crate::bridge::changed();
                Ok(serde_json::to_value(outcome)?)
            }
            Request::KeepBranch {
                task_id,
                session,
                head,
            } => {
                self.check_view(task_id, &session)?;
                self.store.keep_branch(task_id, &head)?;
                Ok(Value::Null)
            }
        }
    }
}

/// Product decision: a finished or archived task untouched for 7 days is idle,
/// and Clean up may remove its copy.
const IDLE_AFTER_MS: i64 = 7 * 24 * 60 * 60 * 1000;

fn idle_before() -> Result<i64> {
    Ok(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())? - IDLE_AFTER_MS)
}

pub(super) fn ensure_percent(value: f64) -> Result<()> {
    ensure!(
        value.is_finite() && value > 0.0 && value <= 100.0,
        "The usage cap must be greater than 0 and at most 100"
    );
    Ok(())
}

const VIEW_CLOSED: &str = "Reopen the task view";

// A free function, so a request can borrow one view and the runtime at once.
fn view_mut(views: &mut [(i64, TaskController)], task_id: i64) -> Result<&mut TaskController> {
    views
        .iter_mut()
        .find(|(id, _)| *id == task_id)
        .map(|(_, controller)| controller)
        .context(VIEW_CLOSED)
}
