use super::notifications::NotificationPreferences;
use anyhow::{bail, ensure, Context, Result};
use app_core::interactive::{self, RuntimeConfig, TaskController, TaskListItem, TaskRuntime};
use app_core::orchestration::{self as flow, Client, Provider};
use app_core::timeline::{TimelineReader, TimelineReference};
use app_core::{
    AccountUse, Crew, CrewRef, CrewRevision, CrewSelection, GitStart, ModelPolicy, Policy,
    RoleBinding, RoleDefinition, RoleRef, Store, Task,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DESKTOP_PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Work {
        request: super::work_api::WorkRequest,
    },
    Conversation {
        request: super::conversation_api::ConversationRequest,
    },
    Open {
        directory: PathBuf,
    },
    Home {
        before: Option<i64>,
    },
    SearchTasks {
        query: String,
        before: Option<i64>,
    },
    CheckCliVersions {},
    PrepareCliUpdate {
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        executable: Option<PathBuf>,
    },
    ConfirmCliUpdate {
        confirmation: String,
    },
    CancelCliUpdate {},
    SetNotifications {
        notifications: NotificationPreferences,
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
    PromoteChat {
        task_id: i64,
        session: String,
        revision: i64,
        project: PathBuf,
        base: String,
    },
    NewTask {
        project: Option<PathBuf>,
        base: String,
        team_id: Option<i64>,
        request: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
    ImportAttachment {
        source: PathBuf,
        task_id: Option<i64>,
        draft_id: Option<String>,
    },
    ClaimAttachments {
        task_id: i64,
        ids: Vec<String>,
    },
    Attachments {
        task_id: i64,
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
    ThreadOpen {
        task_id: i64,
        count: usize,
    },
    ThreadChanges {
        task_id: i64,
        since_revision: i64,
    },
    ThreadEarlier {
        task_id: i64,
        before_ordinal: i64,
        count: usize,
    },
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
    BeginAccountLogin {
        provider: Provider,
        label: String,
        executable: Option<PathBuf>,
        /// Only a previously registered profile may be used for another login.
        profile: Option<PathBuf>,
    },
    RenameAccount {
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        label: String,
    },
    RemoveAccount {
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        /// Omitted for preview; echo the complete preview list to confirm.
        confirmed_uses: Option<Vec<AccountUse>>,
    },
    CancelConnection {},
    ConnectionStatus {},
    VerifyCliConnection {
        provider: Provider,
        account: Option<String>,
    },
    /// Read an account's usage again in the background; Home reports it while running.
    RefreshUsage {
        /// The usage provider, as Home reports it (openai, anthropic, google).
        provider: String,
        account: String,
    },
    SetAccountCredits {
        provider: Provider,
        account: String,
        allowed: bool,
    },
    SetLimits {
        provider: Provider,
        account: Option<String>,
        limits: BTreeMap<String, f64>,
    },
    ProjectInfo {
        project: PathBuf,
    },
    RenameProject {
        project: PathBuf,
        name: Option<String>,
    },
    SetProjectHidden {
        project: PathBuf,
        hidden: bool,
    },
    Crews {},
    Roles {},
    #[serde(rename = "teams")]
    SavedCrews {},
    CreateRole {
        definition: RoleDefinition,
    },
    UpdateRole {
        expected: RoleRef,
        definition: RoleDefinition,
    },
    DeleteRole {
        expected: RoleRef,
    },
    #[serde(rename = "delete_team")]
    DeleteCrew {
        expected: CrewRef,
        replacement_default: Option<i64>,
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
    ApplyRoleRecommendations {
        roles: Vec<i64>,
    },
    AddRecommendedRole {
        role: String,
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
    #[serde(rename = "default_team")]
    SetDefaultCrew {
        id: i64,
    },
    CreateTask {
        project: Option<PathBuf>,
        #[serde(default)]
        mode: WorkspaceMode,
        #[serde(default)]
        base: String,
        #[serde(rename = "team")]
        crew: CrewRef,
        request: String,
    },
    CreateCrewTask {
        project: Option<PathBuf>,
        #[serde(default)]
        mode: WorkspaceMode,
        #[serde(default)]
        base: String,
        crew: CrewSelection,
        request: String,
    },
    CreateTaskWithRoles {
        project: Option<PathBuf>,
        #[serde(default)]
        mode: WorkspaceMode,
        #[serde(default)]
        base: String,
        roles: Vec<RoleRef>,
        planner: Option<i64>,
        request: String,
    },
    PollTaskCreation {
        operation_id: String,
    },
    CancelTaskCreation {
        operation_id: String,
    },
    ContinueWithoutWorktree {
        operation_id: String,
    },
    PrepareTask {
        task_id: i64,
    },
    OpenTask {
        task_id: i64,
    },
    Detach {},
    Poll {
        task_id: i64,
        session: String,
        since_revision: Option<i64>,
        state_only: Option<bool>,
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
    CurrentFolderChanges {
        task_id: i64,
        session: String,
    },
    Diff {
        task_id: i64,
        session: String,
    },
    WorkspaceTree {
        task_id: i64,
        session: String,
    },
    WorkspaceFile {
        task_id: i64,
        session: String,
        path: Vec<u8>,
    },
    ShutdownStatus {},
    Shutdown {},
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceMode {
    #[default]
    Auto,
    Current,
    GitWorktree,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub(super) version: u32,
    #[serde(default)]
    pub(super) starter_version: u32,
    #[serde(default)]
    pub(super) new_task_defaults: NewTaskDefaults,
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
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct NewTaskDefaults {
    pub(super) team_id: Option<i64>,
    pub(super) project: Option<PathBuf>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            starter_version: 1,
            new_task_defaults: NewTaskDefaults::default(),
            runtime: RuntimeConfig {
                clients: vec![],
                catalog: vec![],
                policy: Policy {
                    account_credits: Default::default(),
                    revision: "desktop-unconfigured".into(),
                    models: vec![],
                },
            },
            quota_overrides: BTreeMap::new(),
            role_defaults_initialized: false,
            projects: vec![],
            project_preferences: BTreeMap::new(),
            notifications: NotificationPreferences::default(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectPreferences {
    pub(super) display_name: Option<String>,
    pub(super) hidden: bool,
}

pub(crate) struct AppHost {
    pub(super) directory: PathBuf,
    // Hold the file description for the app's entire lifetime, not each window.
    pub(super) _claim: File,
    pub(super) settings: Settings,
    pub(super) store: Store,
    pub(super) reader: TimelineReader,
    pub(super) runtime: TaskRuntime,
    pub(super) conversations: app_core::conversations::ConversationRuntime,
    pub(super) view: Option<(i64, TaskController)>,
    pub(super) closing: bool,
    pub(super) creation: Option<crate::task_creation::Creation>,
    pub(super) connection: crate::connections::Connection,
    pub(super) cli_checks: crate::cli_updates::Checks,
    pub(super) cli_update: crate::cli_updates::Update,
    pub(super) usage_refresh: crate::usage_refresh::UsageRefresh,
    pub(super) maintenance: Option<crate::storage::Maintenance>,
    pub(super) _changes: app_core::changes::ChangeSubscription,
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.conversations.request_stop();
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
        let _ = self.conversations.shutdown();
        let _ = self.runtime.shutdown();
        let _ = self.connection.stop();
        let _ = self.cli_update.stop();
        self.cli_checks.stop();
        self.maintenance.take();
        // A forked child may still hold this file description before exec.
        // Release the claim after execution workers stop and metadata settings
        // writes are revoked.
        // SAFETY: the File owns a live descriptor for this call. flock has no
        // pointer arguments; std does not expose the required nonblocking advisory lock.
        unsafe { libc::flock(self._claim.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl AppHost {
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
        let claim = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("desktop.lock"))?;
        // The lock protects the native host, while core supervisor claims still
        // protect individual writers from other tools opening the same database.
        ensure!(
            // SAFETY: the File owns a live descriptor for this call. flock has no
            // pointer arguments; std does not expose the required nonblocking advisory lock.
            unsafe { libc::flock(claim.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "Another app instance is already using this store"
        );
        app_core::diagnostics::install(&directory);
        app_core::diagnostic!("host", "opened");
        let config_path = directory.join("settings.json");
        let mut legacy_credits = Vec::new();
        let (mut settings, mut migrated) = (|| -> Result<(Settings, bool)> {
            let result = if config_path.try_exists()? {
                ensure!(
                    fs::metadata(&config_path)?.len() <= 1024 * 1024,
                    "The app settings file is too large"
                );
                let mut value: Value = serde_json::from_slice(&fs::read(&config_path)?)?;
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
                let policy = value
                    .pointer_mut("/runtime/policy")
                    .and_then(Value::as_object_mut)
                    .context("Invalid credit settings")?;
                let has_account_credits = policy.contains_key("account_credits");
                let mut removed_legacy = false;
                for provider in Provider::ALL {
                    let field = provider.credit_setting_key();
                    if let Some(value) = policy.remove(field) {
                        removed_legacy = true;
                        let allowed: bool = serde_json::from_value(value)?;
                        if !has_account_credits {
                            legacy_credits.push((provider, allowed));
                        }
                    }
                }
                (
                    serde_json::from_value::<Settings>(value)?,
                    migrated_catalog || legacy_clients || removed_legacy || !has_account_credits,
                )
            } else {
                (Settings::default(), false)
            };
            ensure!(
                result.0.version == 1,
                "These app settings require a newer app version"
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
        // Only verified, registered accounts inherit the old provider choice.
        // Pending logins and accounts connected later remain disabled.
        for (provider, allowed) in legacy_credits {
            let connected_accounts = settings
                .runtime
                .clients
                .iter()
                .filter(|c| c.provider == provider)
                .filter_map(|c| c.account.as_deref());
            for account in connected_accounts {
                settings
                    .runtime
                    .policy
                    .set_credits(provider, account, allowed);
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
        let changes = store.observe_changes(crate::bridge::store_changed);
        let maintenance = Some(crate::storage::Maintenance::start(
            directory.clone(),
            crate::bridge::storage_changed,
        )?);
        let mut host = Self {
            connection: Default::default(),
            cli_checks: Default::default(),
            cli_update: Default::default(),
            usage_refresh: Default::default(),
            _changes: changes,
            maintenance,
            directory,
            _claim: claim,
            settings,
            store,
            reader,
            runtime,
            conversations: Default::default(),
            view: None,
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
                eprintln!("Could not clean up legacy CLI data: {error:#}");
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
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(directory.join("settings.json"))?;
        File::open(directory)?.sync_all()?;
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

    // Splits a task page into project tasks and chats; the cursor covers both.
    pub(super) fn page(
        &self,
        page: Vec<TaskListItem>,
    ) -> (Vec<TaskListItem>, Vec<TaskListItem>, Option<i64>) {
        let next_before = page.last().map(|task| task.id);
        let (chats, tasks) = page
            .into_iter()
            .partition(|task| self.store.is_standalone_chat(task.id).unwrap_or(false));
        (tasks, chats, next_before)
    }

    pub(super) fn home(&self, before: Option<i64>) -> Result<Value> {
        let mut overview = self.runtime.overview(before, 50)?;
        let (tasks, chats, next_before) = self.page(std::mem::take(&mut overview.tasks));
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
        let mut cli_updates_blocked = serde_json::Map::new();
        for provider in Provider::ALL {
            if let Some(reason) = self.cli_update_blocked(provider) {
                cli_updates_blocked.insert(
                    serde_json::to_value(provider)?
                        .as_str()
                        .expect("Provider serializes as a string enum")
                        .into(),
                    json!(reason),
                );
            }
        }
        let usage = self
            .store
            .usage_windows()?
            .into_iter()
            .filter(|u| u.provider != Provider::Antigravity.identity().0)
            .collect::<Vec<_>>();
        let current_policy = self.runtime.policy()?;
        let mut policy = serde_json::to_value(&current_policy)?;
        policy["windows"] = serde_json::to_value(current_policy.windows())?;
        Ok(
            json!({ "tasks": tasks, "chats": chats, "next_before": next_before, "response_needed": overview.response_needed, "active_tasks": overview.active_tasks, "notification_tasks": overview.notification_tasks, "notifications": self.settings.notifications, "usage": usage, "teams": self.store.saved_crews()?.iter().map(CrewRevision::crew_display_value).collect::<Result<Vec<_>>>()?,
            "default_team": self.store.default_crew()?.reference,
            "clients": self.settings.runtime.clients.iter().filter(|c| DESKTOP_PROVIDERS.contains(&c.provider)).collect::<Vec<_>>(), "catalog": self.catalog_value()?,
            "new_task_defaults": self.settings.new_task_defaults,
            "recommendations": app_core::recommendations::calculate(&self.settings.runtime.clients, &self.settings.runtime.catalog),
            "projects": projects,
            "project_preferences": project_preferences,
            "policy": policy,
            "directory": self.directory, "closing": self.closing,
            "connections": (DESKTOP_PROVIDERS.map(|provider| json!({
                "provider": provider,
                "usage_provider": provider.identity().0,
                "display_name": provider.properties().display_name,
                "brand_key": provider.properties().brand_key,
                "model_menu_order": provider.properties().model_menu_order,
                "multiple_accounts": provider.properties().multiple_accounts,
                "credits_tooltip": provider.properties().credits.tooltip(),
                "executable": self.settings.runtime.clients.iter().find(|c| c.provider == provider).map(|c| &c.executable),
                "inheritance": provider.inheritance(),
            }))),
            "connection": self.connection.snapshot(), "connection_results": self.connection.completed(), "storage": self.maintenance.as_ref().map(|m|m.status()),
            "cli_updates_blocked": cli_updates_blocked, "cli_health": self.cli_health(), "cli_update": self.cli_update.snapshot(),
            "usage_failures": self.usage_refresh.failures(),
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

    pub(super) fn catalog_value(&self) -> Result<Value> {
        let mut catalog = serde_json::to_value(
            self.settings
                .runtime
                .catalog
                .iter()
                .filter(|c| c.model.provider != Provider::Antigravity.identity().0)
                .collect::<Vec<_>>(),
        )?;
        for entry in catalog
            .as_array_mut()
            .expect("The model catalog serializes as an array")
        {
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
            "default_team": self.store.default_crew()?.reference,
        }))
    }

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
        self.conversations
            .ensure_account_idle(client.provider.identity().0, client.account.as_deref())?;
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
        let discovery = client.discover_with_credits(
            &mut self.store,
            &workspace,
            self.settings
                .runtime
                .policy
                .allows_credits(client.provider, client.account.as_deref().unwrap_or("")),
        )?;
        self.accept_connection(client, &discovery, max_percent, overrides)
            .map_err(|error| {
                crate::connections::CatalogFailure {
                    error,
                    model_catalog: discovery.model_catalog().clone(),
                }
                .into()
            })
    }

    pub(super) fn accept_connection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        self.conversations
            .ensure_account_idle(client.provider.identity().0, Some(discovery.account()))?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
        let catalog = discovery.capabilities();
        let observations = discovery.observations();
        self.store.observe_quota_metadata(observations)?;
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        ensure!(
            !catalog.is_empty(),
            "Could not find supported models for the connected account"
        );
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
        self.view = None;
        self.replace_settings(next)?;
        self.fill_recommended_roles()?;
        Ok(
            json!({ "home": self.home(None)?, "observations": observations,
            "cli_version": discovery.cli_version(), "compatibility": discovery.compatibility(),
            "model_catalog": discovery.model_catalog() }),
        )
    }

    pub(super) fn bind_client(
        &self,
        mut client: Client,
        discovery: &app_core::providers::Discovery,
    ) -> Result<Client> {
        let account = discovery.account();
        ensure!(
            client.account.as_deref().is_none_or(|id| id == account),
            "The signed-in account differs from the registered account. Sign in with the original account."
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
            client.label = Some("Existing account".into());
        }
        Ok(client)
    }

    pub(super) fn switch_cli(
        &mut self,
        client: Client,
    ) -> Result<app_core::providers::ModelCatalogDiagnostics> {
        ensure!(
            !self.connection.busy(),
            "Wait for CLI connection verification to finish, then check again"
        );
        self.conversations
            .ensure_account_idle(client.provider.identity().0, None)?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish running tasks before applying the CLI"
        );
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        let discovery = client.discover_with_credits(
            &mut self.store,
            &workspace,
            self.settings
                .runtime
                .policy
                .allows_credits(client.provider, client.account.as_deref().unwrap_or("")),
        )?;
        let mut model_catalog = discovery.model_catalog().clone();
        self.accept_reconnection(client, &discovery, &mut model_catalog)
            .map_err(|error| crate::connections::CatalogFailure {
                error,
                model_catalog: model_catalog.clone(),
            })?;
        Ok(model_catalog)
    }

    pub(super) fn accept_reconnection(
        &mut self,
        client: Client,
        discovery: &app_core::providers::Discovery,
        model_catalog: &mut app_core::providers::ModelCatalogDiagnostics,
    ) -> Result<()> {
        self.conversations
            .ensure_account_idle(client.provider.identity().0, None)?;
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
        self.conversations
            .ensure_account_idle(provider.identity().0, account.as_deref())?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing connection settings"
        );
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
        self.connection.start(
            crate::connections::Pending {
                provider,
                account: saved.and_then(|c| c.account.clone()),
                profile: saved.and_then(|c| c.profile.clone()),
                label: saved.and_then(|c| c.label.clone()),
                login: false,
                executable: executable.or_else(|| saved.map(|c| c.executable.clone())),
                workspace,
                max_percent,
                limits,
                policy_revision: self.settings.runtime.policy.revision.clone(),
                preserve_policy: saved.is_some(),
                rehearsal: saved.and_then(|client| client.rehearsal.clone()),
            },
            self.directory.join("tasks.sqlite"),
            self.settings.runtime.policy.allows_credits(
                provider,
                saved.and_then(|c| c.account.as_deref()).unwrap_or(""),
            ),
        )?;
        self.home(None)
    }

    pub(super) fn begin_account_login(
        &mut self,
        provider: Provider,
        label: String,
        executable: Option<PathBuf>,
        profile: Option<PathBuf>,
    ) -> Result<Value> {
        ensure!(
            provider.properties().multiple_accounts,
            "GPT and Claude support adding accounts"
        );
        self.conversations
            .ensure_account_idle(provider.identity().0, None)?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish running tasks before registering an account"
        );
        ensure!(
            self.creation.as_ref().is_none_or(|c| c.response.is_some()),
            "Wait for workspace creation to finish before registering an account"
        );
        let label = label.trim().to_owned();
        ensure!(
            !label.is_empty()
                && label.chars().count() <= 40
                && !label.chars().any(char::is_control),
            "Enter an account name of 1–40 characters"
        );
        let saved = if let Some(profile) = &profile {
            Some(
                self.settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| c.provider == provider && c.profile.as_ref() == Some(profile))
                    .cloned()
                    .context("The registered account profile was not found")?,
            )
        } else {
            None
        };
        ensure!(
            !self
                .settings
                .runtime
                .clients
                .iter()
                .any(|c| c.provider == provider
                    && (saved.is_none() || c.profile != profile)
                    && c.label.as_deref() == Some(&label)),
            "This account name is already in use"
        );
        if saved.is_none() {
            ensure!(
                !self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .any(|c| c.provider == provider && c.profile.is_some() && c.account.is_none()),
                "Finish signing in to the pending account first"
            );
        }
        let executable = crate::connections::find_executable(
            provider,
            executable
                .as_deref()
                .or_else(|| saved.as_ref().map(|c| c.executable.as_path())),
        )?;
        let workspace = self.directory.join("discovery");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&workspace)?;
        let mut next = self.settings.clone();
        let new_registration = saved.is_none();
        let mut new_profile = None;
        let client = if let Some(mut saved) = saved {
            saved.executable = executable;
            saved.label = Some(label);
            saved
        } else {
            let root = self.directory.join("accounts");
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root)?;
            let profile = tempfile::Builder::new()
                .prefix(provider.identity().0)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(root)?;
            let path = profile.path().to_path_buf();
            new_profile = Some(profile);
            Client {
                provider,
                executable,
                profile: Some(path),
                account: None,
                label: Some(label),
                cli_version: None,
                compatibility: None,
                rehearsal: None,
                connection_evidence: None,
                connection_error: None,
                connection_checked_at_ns: 0,
                model_catalog: None,
            }
        };
        if new_registration {
            next.runtime.clients.push(client.clone());
            self.runtime.edit_accounts(&next.runtime, None, |runtime| {
                let mut saved = next.clone();
                saved.runtime = runtime.clone();
                Self::write_settings(&self.directory, &saved)
            })?;
            self.sync_account_labels(&next)?;
            if let Some(profile) = new_profile {
                let _ = profile.keep();
            }
            self.view = None;
            self.replace_settings(next)?;
        }
        self.connection.start(
            crate::connections::Pending {
                provider,
                account: client.account.clone(),
                profile: client.profile,
                label: client.label,
                login: true,
                executable: Some(client.executable),
                workspace,
                max_percent: 100.0,
                limits: BTreeMap::new(),
                policy_revision: self.settings.runtime.policy.revision.clone(),
                preserve_policy: client.account.is_some(),
                rehearsal: client.rehearsal.clone(),
            },
            self.directory.join("tasks.sqlite"),
            self.settings
                .runtime
                .policy
                .allows_credits(provider, client.account.as_deref().unwrap_or("")),
        )?;
        self.home(None)
    }

    pub(super) fn finish_connection(&mut self) {
        let Some(result) = self.connection.take_finished() else {
            return;
        };
        let required_error = result.as_ref().err().map(ToString::to_string);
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
                "Usage or billing settings changed during verification. Connect again."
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
                self.cli_update.connected_account(&account);
            }
        }
        self.connection
            .finish(&result, version, compatibility, model_catalog);
        self.record_cli_connection(required_error);
        self.cli_update.reconnected(&result);
        if let Err(error) = self.connection.start_next() {
            self.connection.finish(&Err(error), None, None, None);
        }
        if !self.cli_update.busy() {
            let _ = self.runtime.set_cli_updating(None);
        }
    }

    pub(super) fn set_account_credits(
        &mut self,
        provider: Provider,
        account: &str,
        allowed: bool,
    ) -> Result<Value> {
        self.conversations
            .ensure_account_idle(provider.identity().0, Some(account))?;
        self.runtime.end_limit_waits()?;
        ensure!(
            !self.runtime.has_active_work(),
            "Finish or cancel running tasks before changing additional-credit settings"
        );
        let mut clients = self
            .settings
            .runtime
            .clients
            .iter()
            .filter(|c| c.provider == provider && c.account.as_deref() == Some(account));
        let client = clients
            .next()
            .filter(|_| !account.is_empty())
            .context("The registered account was not found")?
            .clone();
        ensure!(
            clients.next().is_none(),
            "The account has duplicate connections"
        );
        let mut next = self.settings.clone();
        if !allowed {
            provider.revoke_credit_speeds(&self.store, &mut next.runtime.catalog, account)?;
        } else {
            ensure!(
                !self.connection.login_active(),
                "Finish signing in before changing credit settings"
            );
            let workspace = self.directory.join("discovery");
            fs::create_dir_all(&workspace)?;
            let discovery = client.discover_with_credits(&mut self.store, &workspace, allowed)?;
            next.runtime.catalog.retain(|c| {
                c.model.provider != provider.identity().0 || c.model.account != account
            });
            next.runtime.catalog.extend(discovery.capabilities());
            let saved = next
                .runtime
                .clients
                .iter_mut()
                .find(|c| c.provider == provider && c.account.as_deref() == Some(account))
                .context("The registered account was not found")?;
            saved.accept_discovery(&discovery)?;
        }
        next.runtime.policy.set_credits(provider, account, allowed);
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.save_settings(&next)?;
        self.replace_settings(next)?;
        self.home(None)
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

    fn automatic_crew(&self, chat: bool) -> Result<CrewSelection> {
        let roles = self.store.roles()?;
        let team = self.store.default_crew()?;
        let lead = team
            .config
            .roles
            .iter()
            .find(|role| Some(role.id.as_str()) == team.config.orchestrator.as_deref())
            .context("The default team has no Lead")?
            .definition
            .context("The Lead role is missing")?;
        if chat {
            return Ok(CrewSelection::Role { role: lead });
        }
        let selected = roles
            .into_iter()
            .filter(|r| r.definition.model.is_some() && r.definition.effort.is_some())
            .map(|r| r.reference)
            .collect::<Vec<_>>();
        ensure!(
            selected.iter().any(|r| r.id == lead.id),
            "Connect Claude or Codex to configure the Lead model"
        );
        Ok(CrewSelection::AdHoc {
            roles: selected,
            planner: Some(lead.id),
        })
    }

    pub(super) fn create_task(
        &mut self,
        project: Option<PathBuf>,
        mode: WorkspaceMode,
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
                "Start a chat without selecting an internal workspace"
            );
            let mut next = self.settings.clone();
            next.projects.retain(|p| p != &project);
            next.projects.insert(0, project.clone());
            next.projects.truncate(20);
            self.save_settings(&next)?;
            self.replace_settings(next)?;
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
        )?);
        if mode == WorkspaceMode::Auto {
            return Ok(
                json!({"operation_id": creation.id, "state": "preparing", "progress": creation.control.snapshot()}),
            );
        }
        // Legacy callers wait for the same worker and keep their response shape.
        // Their saved Current choice never bypasses Git isolation.
        let id = creation.id.clone();
        let response = self.finish_creation(&id, true)?;
        if response["state"] == "ready" {
            Ok(response["result"].clone())
        } else {
            bail!(
                "{}",
                response["error"]
                    .as_str()
                    .unwrap_or("Could not create the workspace")
            )
        }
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
        let run_error = self.run_current().err().map(|e| format!("{e:#}"));
        Ok(
            json!({ "task_id": task.id, "view": self.current(None, None)?,
            "home": self.home(None)?, "run_error": run_error, "git_start": start }),
        )
    }

    pub(super) fn stop_creation(&mut self, id: &str, fallback: bool) -> Result<Value> {
        let creation = self
            .creation
            .as_mut()
            .filter(|c| c.id == id)
            .context("Check the workspace creation request again")?;
        ensure!(
            creation.response.is_none(),
            "This creation request has already finished"
        );
        ensure!(
            !creation.cancelled && !creation.fallback,
            "A stop has already been requested"
        );
        ensure!(
            !fallback || creation.project.is_some(),
            "A chat has no project worktree to bypass"
        );
        creation.cancelled = !fallback;
        creation.fallback = fallback;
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
                json!({"operation_id": id, "state": if creation.cancelled || creation.fallback { "stopping" } else { "creating" }, "progress": creation.control.snapshot()}),
            );
        }
        let mut creation = self
            .creation
            .take()
            .expect("The matching workspace creation was checked above");
        let outcome = creation.join();
        let snapshot = creation.control.snapshot();
        let mut retained_task_id = outcome
            .as_ref()
            .ok()
            .map(|(t, _)| t.id)
            .or(snapshot.task_id);
        let result = (|| -> Result<Value> {
            if creation.cancelled || creation.fallback {
                let task_id = outcome
                    .as_ref()
                    .ok()
                    .map(|(t, _)| t.id)
                    .or(snapshot.task_id);
                if let Some(task_id) = task_id {
                    self.store.trash_task(task_id)?;
                }
                if creation.fallback {
                    let project = creation
                        .project
                        .as_deref()
                        .context("A chat has no project worktree")?;
                    let summary = self.store.git_source_summary(project)?;
                    let task = self.store.create_task_with_crew(
                        &creation.request,
                        project,
                        &creation.crew,
                    )?;
                    retained_task_id = Some(task.id);
                    let mut response = self.activate_created(task, None, Some(project))?;
                    response["source_uncommitted"] = json!(summary.map(|s| s.uncommitted));
                    response["without_worktree"] = json!(true);
                    Ok(json!({"operation_id": id, "state": "ready", "result": response}))
                } else {
                    Ok(
                        json!({"operation_id": id, "state": "cancelled", "retained_task_id": task_id}),
                    )
                }
            } else {
                let (task, start) = outcome?;
                self.store
                    .claim_initial_attachments(task.id, &creation.attachments)?;
                Ok(
                    json!({"operation_id": id, "state": "ready", "result": self.activate_created(task, start, creation.project.as_deref())?}),
                )
            }
        })();
        let response = match result {
            Ok(value) => value,
            Err(error) => {
                json!({"operation_id": id, "state": "failed", "error": format!("{error:#}"), "retained_task_id": retained_task_id})
            }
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
        self.view = Some((task_id, controller));
        self.current(None, None)
    }

    pub(super) fn run_current(&mut self) -> Result<()> {
        let (_, controller) = self.view.as_mut().context("Select a task")?;
        let snapshot = controller.snapshot()?;
        controller.apply(interactive::Action::Run {
            session: snapshot.session,
            revision: snapshot.revision,
            workflow_revision: snapshot.workflow_revision,
        })
    }

    pub(super) fn sync_thread(&self, task_id: i64) -> Result<()> {
        if let Some((selected, controller)) = &self.view {
            if *selected == task_id {
                let control = controller.snapshot()?;
                self.store
                    .thread_runtime(task_id, control.running, control.question.as_deref())?;
            }
        }
        Ok(())
    }

    pub(super) fn current(
        &self,
        since_revision: Option<i64>,
        known_report: Option<i64>,
    ) -> Result<Value> {
        let (task_id, controller) = self.view.as_ref().context("Select a task")?;
        let control = controller.snapshot()?;
        self.store
            .thread_runtime(*task_id, control.running, control.question.as_deref())?;
        let (report_revision, report) = self.store.report_update(*task_id, known_report)?;
        let thread = match since_revision {
            Some(revision) => serde_json::to_value(self.store.thread_changes(*task_id, revision)?)?,
            None => serde_json::to_value(self.store.thread_open(*task_id, 40)?)?,
        };
        Ok(
            json!({ "control": control, "report": report, "report_revision": report_revision,
            "workspace": self.store.workspace_location(*task_id)?,
            "storage": self.maintenance.as_ref().map(|m|m.status()), "thread": thread }),
        )
    }

    pub(super) fn check_view(&self, task_id: i64, session: &str) -> Result<()> {
        let (id, controller) = self.view.as_ref().context("Reopen the task view")?;
        ensure!(
            *id == task_id && controller.session() == session,
            "The task view changed. Reload it."
        );
        Ok(())
    }

    pub(crate) fn dispatch(&mut self, request: Request) -> Result<Value> {
        // Shutdown must remain reachable if a worker failed unexpectedly.
        if !matches!(request, Request::Shutdown {}) {
            self.conversations.refresh();
        }
        if matches!(request, Request::ShutdownStatus {}) {
            return Ok(json!({
                "running_tasks": self.runtime.active_task_count() + self.conversations.active_count(),
                "creating_task": self.creation.as_ref().is_some_and(|c| c.response.is_none()),
                "connecting": self.connection.busy() || self.cli_update.busy(),
            }));
        }
        if matches!(request, Request::Shutdown {}) {
            self.closing = true;
            self.conversations.request_stop();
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
            let conversations_stopped = self.conversations.shutdown();
            let runtime_stopped = self.runtime.shutdown();
            let connection_stopped = self.connection.stop();
            let update_stopped = self.cli_update.stop();
            self.cli_checks.stop();
            let task_id = creation_task?;
            conversations_stopped?;
            runtime_stopped?;
            connection_stopped?;
            update_stopped?;
            if let Some(task_id) = task_id {
                self.store.trash_task(task_id)?;
            }
            self.creation = None;
            self.view = None;
            self.maintenance.take();
            return Ok(json!({ "stopped": true }));
        }
        if let Request::Work { request } = request {
            ensure!(
                !self.closing || request.read_only(),
                "App shutdown is in progress. Wait before editing records."
            );
            return self.work_request(request);
        }
        if self.closing {
            if let Request::Conversation { request } = request {
                if request.observes_or_stops() {
                    return self.conversation_request(request);
                }
            }
            bail!("App shutdown is in progress. Try shutting down again.");
        }
        // Cleanup must remain reachable even if a metadata writer poisoned the
        // policy. Ordinary requests still reject that state.
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        if matches!(request, Request::CancelConnection {}) {
            self.connection.cancel();
        }
        self.finish_connection();
        self.finish_cli_checks()?;
        self.finish_cli_update();
        if self.cli_update.busy()
            && matches!(
                request,
                Request::Connect { .. }
                    | Request::BeginConnection { .. }
                    | Request::BeginAccountLogin { .. }
                    | Request::VerifyCliConnection { .. }
                    | Request::RemoveAccount { .. }
            )
        {
            bail!("Wait for the CLI update and reconnection to finish.");
        }
        // A failed account cleanup must not prevent observing or stopping an
        // existing worker. These requests cannot start a new task execution;
        // responses only control work that was already admitted.
        let conversation_control =
            matches!(&request, Request::Conversation { request } if request.observes_or_stops());
        if !conversation_control
            && !matches!(
                request,
                Request::OpenTask { .. }
                    | Request::Poll { .. }
                    | Request::ThreadOpen { .. }
                    | Request::ThreadChanges { .. }
                    | Request::ThreadEarlier { .. }
                    | Request::Detach {}
                    | Request::Action {
                        action: interactive::Action::Cancel { .. }
                            | interactive::Action::Recover { .. }
                            | interactive::Action::Respond { .. },
                        ..
                    }
            )
        {
            self.finish_account_removal()?;
        }
        if matches!(
            request,
            Request::CreateTask { .. }
                | Request::CreateCrewTask { .. }
                | Request::CreateTaskWithRoles { .. }
                | Request::Action { .. }
        ) {
            ensure!(
                !self.connection.login_active(),
                "Finish or cancel account sign-in before running a task"
            );
        }
        match request {
            Request::Work { .. } => unreachable!("Data requests return before runtime maintenance"),
            Request::Conversation { request } => self.conversation_request(request),
            Request::Open { .. } | Request::ShutdownStatus {} | Request::Shutdown {} => {
                bail!("The app is already open")
            }
            Request::Home { before } => self.home(before),
            Request::SearchTasks { query, before } => {
                let found = self.runtime.search(&query, before, 50)?;
                let (tasks, chats, next_before) = self.page(found.tasks);
                Ok(json!({ "tasks": tasks, "chats": chats, "next_before": next_before }))
            }
            Request::CheckCliVersions {} => {
                self.check_cli_versions();
                self.home(None)
            }
            Request::PrepareCliUpdate {
                provider,
                account,
                profile,
                executable,
            } => self.prepare_cli_update(provider, account, profile, executable),
            Request::ConfirmCliUpdate { confirmation } => self.confirm_cli_update(&confirmation),
            Request::CancelCliUpdate {} => {
                self.cli_update.cancel();
                if self
                    .cli_update
                    .snapshot()
                    .is_some_and(|s| s.stage == crate::cli_updates::UpdateStage::Reconnecting)
                {
                    self.connection.cancel();
                }
                self.home(None)
            }
            Request::SetNotifications { notifications } => {
                if notifications != self.settings.notifications {
                    let mut next = self.settings.clone();
                    next.notifications = notifications;
                    // Notification preferences have no effect on accounts or execution.
                    self.save_settings(&next)?;
                    self.replace_settings(next)?;
                }
                self.home(None)
            }
            Request::Storage {} => Ok(serde_json::to_value(
                self.maintenance.as_ref().map(|m| m.status()),
            )?),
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
                let snapshot = self
                    .view
                    .as_ref()
                    .context("Reopen the chat")?
                    .1
                    .snapshot()?;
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
            Request::PromoteChat {
                task_id,
                session,
                revision,
                project,
                base,
            } => {
                self.check_view(task_id, &session)?;
                let snapshot = self
                    .view
                    .as_ref()
                    .context("Reopen the chat")?
                    .1
                    .snapshot()?;
                ensure!(
                    !snapshot.running
                        && snapshot.pending.is_none()
                        && snapshot.recovery.is_none()
                        && snapshot.workflow_revision == revision,
                    "Finish the chat turn and reload it before making it a task"
                );
                ensure!(
                    self.store.is_standalone_chat(task_id)?,
                    "This chat was already made a task"
                );
                let selection = self.automatic_crew(false)?;
                let project = project.canonicalize()?;
                let control = app_core::GitCreationControl::new(crate::bridge::changed);
                let start = self
                    .store
                    .git_task_start(&project, &base, &control)?
                    .context("Choose a Git repository folder")?;
                self.runtime.close_task(task_id)?;
                self.view = None;
                let task = self
                    .store
                    .promote_chat_to_git_task(task_id, &project, &start, &selection, &control)?;
                self.activate_created(task, Some(start), Some(&project))
            }
            Request::NewTask {
                project,
                base,
                team_id,
                request,
                attachments,
            } => {
                if let Some(project) = &project {
                    self.store
                        .git_source_summary(project)?
                        .context("Choose a Git repository folder")?;
                }
                let selection = if let Some(id) = team_id {
                    CrewSelection::Saved {
                        crew: self
                            .store
                            .saved_crews()?
                            .into_iter()
                            .find(|c| c.reference.id == id)
                            .context("Select a saved team")?
                            .reference,
                    }
                } else {
                    self.automatic_crew(project.is_none())?
                };
                self.store.attachment_input(None, &attachments)?;
                let mut next = self.settings.clone();
                next.new_task_defaults = NewTaskDefaults {
                    team_id,
                    project: project.clone(),
                };
                self.save_settings(&next)?;
                self.replace_settings(next)?;
                let response =
                    self.create_task(project, WorkspaceMode::Auto, base, request, selection)?;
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
            Request::ClaimAttachments { task_id, ids } => {
                self.store.claim_attachments(task_id, &ids)?;
                Ok(json!({"attachments":self.store.task_attachments(task_id)?}))
            }
            Request::Attachments { task_id } => {
                Ok(json!({"attachments":self.store.task_attachments(task_id)?}))
            }
            Request::DiscardDraftAttachment { id, draft_id } => {
                self.store.discard_draft_attachment(&id, &draft_id)?;
                Ok(json!({}))
            }
            Request::AttachmentInput { task_id, ids } => {
                Ok(json!({"text":self.store.attachment_input(task_id,&ids)?}))
            }
            Request::TaskPlan { task_id } => {
                Ok(serde_json::to_value(self.store.task_plan(task_id)?)?)
            }
            Request::RenameTask { task_id, title } => {
                self.store.rename_task(task_id, &title)?;
                self.home(None)
            }
            Request::ArchiveTask { task_id, archived } => {
                self.ensure_creation_released(task_id)?;
                if archived {
                    self.runtime.close_task(task_id)?;
                    if self.view.as_ref().is_some_and(|(id, _)| *id == task_id) {
                        self.view = None;
                    }
                }
                self.store.set_task_archived(task_id, archived)?;
                if archived {
                    self.store.retire_git_workspace(task_id)?;
                }
                self.home(None)
            }
            Request::Archive {} => Ok(json!({"tasks":self.store.archived_tasks()?})),
            Request::TrashTask { task_id } => {
                self.ensure_creation_released(task_id)?;
                self.runtime.close_task(task_id)?;
                if self.view.as_ref().is_some_and(|(id, _)| *id == task_id) {
                    self.view = None;
                }
                self.store.trash_task(task_id)?;
                self.store.retire_git_workspace(task_id)?;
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
            Request::ThreadOpen { task_id, count } => {
                self.sync_thread(task_id)?;
                Ok(serde_json::to_value(
                    self.store.thread_open(task_id, count)?,
                )?)
            }
            Request::ThreadChanges {
                task_id,
                since_revision,
            } => {
                self.sync_thread(task_id)?;
                Ok(serde_json::to_value(
                    self.store.thread_changes(task_id, since_revision)?,
                )?)
            }
            Request::ThreadEarlier {
                task_id,
                before_ordinal,
                count,
            } => Ok(serde_json::to_value(self.store.thread_earlier(
                task_id,
                before_ordinal,
                count,
            )?)?),

            Request::Connect {
                client,
                workspace,
                max_percent,
                limits,
            } => {
                let recovery = crate::cli_updates::Recovery::client(&client);
                self.connect(client, workspace.as_deref(), max_percent, &limits)
                    .map_err(|error| crate::cli_updates::Failure { error, recovery }.into())
            }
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
            Request::BeginAccountLogin {
                provider,
                label,
                executable,
                profile,
            } => self.begin_account_login(provider, label, executable, profile),
            Request::RenameAccount {
                provider,
                account,
                profile,
                label,
            } => self.rename_account(provider, account.as_deref(), profile.as_deref(), &label),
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
            Request::CancelConnection {} => self.home(None),
            Request::ConnectionStatus {} => self.home(None),
            Request::VerifyCliConnection { provider, account } => {
                let client = self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| {
                        c.provider == provider
                            && match account.as_deref() {
                                Some(id) => c.account.as_deref() == Some(id),
                                None => c.profile.is_none(),
                            }
                    })
                    .cloned()
                    .context("Connect a provider first")?;
                let recovery = crate::cli_updates::Recovery::client(&client);
                let model_catalog = self
                    .switch_cli(client)
                    .map_err(|error| crate::cli_updates::Failure { error, recovery })?;
                let mut home = self.home(None)?;
                home["model_catalog"] = serde_json::to_value(model_catalog)?;
                Ok(home)
            }
            Request::RefreshUsage { provider, account } => {
                ensure!(
                    !self.cli_update.busy()
                        || self.cli_update.snapshot().is_none_or(|s| s
                            .recovery
                            .provider
                            .identity()
                            .0
                            != provider),
                    "Wait for the CLI update and reconnection to finish."
                );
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
            Request::SetAccountCredits {
                provider,
                account,
                allowed,
            } => {
                ensure!(
                    !allowed
                        || !self.cli_update.busy()
                        || self
                            .cli_update
                            .snapshot()
                            .is_none_or(|s| s.recovery.provider != provider),
                    "Wait for the CLI update and reconnection to finish."
                );
                self.set_account_credits(provider, &account, allowed)
            }
            Request::SetLimits {
                provider,
                account,
                limits,
            } => self.set_limits(provider, account.as_deref(), &limits),
            Request::ProjectInfo { project } => Ok(json!({
                "git": self.store.git_source_summary(&project)?,
            })),
            Request::RenameProject { project, name } => {
                let name = name
                    .map(|name| name.trim().to_owned())
                    .filter(|name| !name.is_empty());
                self.update_project_preferences(&project, |preferences| {
                    preferences.display_name = name
                })?;
                self.home(None)
            }
            Request::SetProjectHidden { project, hidden } => {
                self.update_project_preferences(&project, |preferences| {
                    preferences.hidden = hidden
                })?;
                self.home(None)
            }
            Request::Crews {} => self.crews(),
            Request::Roles {} => {
                Ok(json!({ "roles": self.store.roles()?, "models": self.catalog_value()? }))
            }
            Request::SavedCrews {} => Ok(serde_json::to_value(
                self.store
                    .saved_crews()?
                    .iter()
                    .map(CrewRevision::crew_display_value)
                    .collect::<Result<Vec<_>>>()?,
            )?),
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
            Request::DeleteRole { expected } => {
                self.store.delete_role(expected)?;
                self.crews()
            }
            Request::DeleteCrew {
                expected,
                replacement_default,
            } => {
                self.store.delete_crew(expected, replacement_default)?;
                self.crews()
            }
            Request::UpdateCrewRoles {
                expected,
                bindings,
                planner,
            } => self
                .store
                .update_crew_roles(expected, &bindings, planner, &self.settings.runtime.catalog)?
                .crew_display_value(),
            Request::CreateCrewFromRoles {
                name,
                bindings,
                planner,
            } => {
                ensure!(name.len() <= 256, "Enter a team name within 256 bytes");
                self.store
                    .create_crew_from_roles(
                        name,
                        &bindings,
                        planner,
                        &self.settings.runtime.catalog,
                    )?
                    .crew_display_value()
            }
            Request::ApplyRoleRecommendations { roles } => {
                let recommendations = app_core::recommendations::calculate(
                    &self.settings.runtime.clients,
                    &self.settings.runtime.catalog,
                );
                let roles = self.store.apply_role_recommendations(
                    &roles,
                    &recommendations,
                    &self.settings.runtime.catalog,
                )?;
                Ok(json!({ "roles": roles, "models": self.catalog_value()? }))
            }
            Request::AddRecommendedRole { role } => {
                let mut definition = app_core::RoleDefinition::starter(&role)?
                    .context("The app has no default role for this recommendation")?;
                ensure!(
                    !self
                        .store
                        .roles()?
                        .iter()
                        .any(|r| r.definition.name == definition.name),
                    "You already have a {} role",
                    definition.name
                );
                let recommendations = app_core::recommendations::calculate(
                    &self.settings.runtime.clients,
                    &self.settings.runtime.catalog,
                );
                let choice = recommendations
                    .for_role(&definition.name)
                    .context("No connected model is recommended for this role yet")?;
                definition.model = choice.model.clone();
                definition.effort = choice.effort.clone();
                Ok(serde_json::to_value(self.store.create_role(
                    definition,
                    &self.settings.runtime.catalog,
                )?)?)
            }
            Request::TaskExecution { task_id, session } => {
                self.check_view(task_id, &session)?;
                self.store.task_crew_revision(task_id)?.display_value()
            }
            Request::CopyCrew { source, name } => {
                ensure!(name.len() <= 256, "Enter a team name within 256 bytes");
                self.store.copy_crew(source, name)?;
                self.home(None)
            }
            Request::SetDefaultCrew { id } => {
                self.store.set_default_crew(id)?;
                self.home(None)
            }
            Request::CreateTask {
                project,
                mode,
                base,
                crew,
                request,
            } => self.create_task(project, mode, base, request, CrewSelection::Saved { crew }),
            Request::CreateCrewTask {
                project,
                mode,
                base,
                crew,
                request,
            } => self.create_task(project, mode, base, request, crew),
            Request::CreateTaskWithRoles {
                project,
                mode,
                base,
                roles,
                planner,
                request,
            } => self.create_task(
                project,
                mode,
                base,
                request,
                CrewSelection::AdHoc { roles, planner },
            ),
            Request::PollTaskCreation { operation_id } => self.poll_creation(&operation_id),
            Request::CancelTaskCreation { operation_id } => {
                self.stop_creation(&operation_id, false)
            }
            Request::ContinueWithoutWorktree { operation_id } => {
                self.stop_creation(&operation_id, true)
            }
            Request::PrepareTask { task_id } => {
                self.prepare(task_id)?;
                self.open_task(task_id)
            }
            Request::OpenTask { task_id } => self.open_task(task_id),
            Request::Detach {} => {
                self.view = None;
                Ok(json!({ "detached": true }))
            }
            Request::Poll {
                task_id,
                session,
                since_revision,
                state_only,
                report_revision,
            } => {
                self.check_view(task_id, &session)?;
                if state_only == Some(true) {
                    let (report_revision, report) =
                        self.store.report_update(task_id, report_revision)?;
                    Ok(
                        json!({"control": self.view.as_ref().context("Select a task")?.1.snapshot()?, "report": report, "report_revision": report_revision, "storage": self.maintenance.as_ref().map(|m|m.status())}),
                    )
                } else {
                    self.current(since_revision, report_revision)
                }
            }
            Request::Action { task_id, action } => {
                let (id, controller) = self.view.as_mut().context("Select a task")?;
                ensure!(*id == task_id, "The task view changed");
                controller.apply(action)?;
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
            Request::CurrentFolderChanges { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.current_folder_changes(task_id)?,
                )?)
            }
            Request::Diff { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.workspace_changes(task_id)?,
                )?)
            }
            Request::WorkspaceTree { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(self.store.workspace_tree(task_id)?)?)
            }
            Request::WorkspaceFile {
                task_id,
                session,
                path,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.workspace_file(task_id, &path)?,
                )?)
            }
        }
    }
}

pub(super) fn ensure_percent(value: f64) -> Result<()> {
    ensure!(
        value.is_finite() && value > 0.0 && value <= 100.0,
        "The usage cap must be greater than 0 and at most 100"
    );
    Ok(())
}
