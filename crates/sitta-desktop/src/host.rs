use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sitta_core::{
    interactive::{self, RuntimeConfig, TaskController, TaskRuntime},
    orchestration::{self as flow, Client, Provider},
    timeline::{TimelineCursor, TimelineReader, TimelineReference},
    *,
};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Open {
        directory: PathBuf,
    },
    Home {
        before: Option<i64>,
    },
    Trash {
        before: Option<i64>,
    },
    TrashTask {
        task_id: i64,
    },
    RestoreTask {
        task_id: i64,
    },
    Storage {},
    History {
        task_id: i64,
        session: String,
        before: Option<i64>,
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
    CliUpdates {},
    PrepareCliLogin {
        provider: Provider,
    },
    VerifyCliConnection {
        provider: Provider,
    },
    CancelCliUpdate {},
    DiscardCliUpdate {
        provider: Provider,
    },
    CheckCliUpdates {
        #[serde(default)]
        force: bool,
    },
    InstallCliUpdate {
        provider: Provider,
        version: String,
    },
    ApplyCliUpdate {
        provider: Provider,
    },
    RollbackCliUpdate {
        provider: Provider,
    },
    SetClaudeCredits {
        allowed: bool,
    },
    SetLimits {
        provider: Provider,
        limits: BTreeMap<String, f64>,
    },
    ProjectInfo {
        project: PathBuf,
    },
    Crews {},
    Roles {},
    RecommendRoles {
        model: ModelId,
        effort: Effort,
    },
    RoleRecommendations {
        task_id: i64,
    },
    ApplyRoleRecommendation {
        task_id: i64,
        revision: i64,
        role: RoleRef,
    },
    Teams {},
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
    DeleteTeam {
        expected: ExecutionRef,
        replacement_default: Option<i64>,
    },
    UpdateRoleTeam {
        expected: ExecutionRef,
        bindings: Vec<RoleBinding>,
        planner: Option<i64>,
    },
    CreateRoleTeam {
        name: String,
        bindings: Vec<RoleBinding>,
        planner: Option<i64>,
    },
    SetRoleModel {
        expected: ExecutionRef,
        role: i64,
        model: Option<ModelId>,
    },
    SetRoleSpeed {
        expected: ExecutionRef,
        role: i64,
        speed: Option<Speed>,
    },
    SetRoleExecution {
        expected: ExecutionRef,
        role: i64,
        model: Option<ModelId>,
        effort: Option<Effort>,
        speed: Option<Speed>,
    },
    TaskExecution {
        task_id: i64,
        session: String,
    },
    ConfigureTeam {
        expected: ExecutionRef,
        model: ModelId,
        effort: Effort,
    },
    CopyTeam {
        source: ExecutionRef,
        name: String,
    },
    DefaultTeam {
        id: i64,
    },
    CreateTask {
        project: PathBuf,
        #[serde(default)]
        mode: WorkspaceMode,
        #[serde(default)]
        base: String,
        team: ExecutionRef,
        request: String,
    },
    CreateCrewTask {
        project: PathBuf,
        #[serde(default)]
        mode: WorkspaceMode,
        #[serde(default)]
        base: String,
        crew: CrewSelection,
        request: String,
    },
    CreateTaskWithRoles {
        project: PathBuf,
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
    DeliveryStatus {
        task_id: i64,
        session: String,
    },
    DeliverTask {
        task_id: i64,
        session: String,
        message_id: String,
        intent: DeliveryIntent,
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
        cursor: Option<TimelineCursor>,
        state_only: Option<bool>,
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
    Shutdown {},
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WorkspaceMode {
    #[default]
    Auto,
    Current,
    GitWorktree,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DeliveryIntent {
    PublishReview,
    BringBack,
    ResolveConflicts,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    runtime: RuntimeConfig,
    catalog: Vec<ModelCapabilities>,
    projects: Vec<PathBuf>,
    /// Legacy settings remain readable; new task placement ignores them.
    #[serde(default)]
    project_modes: BTreeMap<PathBuf, WorkspaceMode>,
    #[serde(default)]
    previous_clients: Vec<Client>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            runtime: RuntimeConfig {
                clients: vec![],
                policy: Policy {
                    allow_claude_credits: Default::default(),
                    revision: "desktop-unconfigured".into(),
                    models: vec![],
                },
            },
            catalog: vec![],
            projects: vec![],
            project_modes: BTreeMap::new(),
            previous_clients: vec![],
        }
    }
}

pub(super) struct AppHost {
    directory: PathBuf,
    // Hold the file description for the app's entire lifetime, not each window.
    _claim: File,
    settings: Settings,
    store: Store,
    reader: TimelineReader,
    runtime: TaskRuntime,
    view: Option<(i64, TaskController)>,
    closing: bool,
    creation: Option<crate::task_creation::Creation>,
    cli_updates: crate::cli_updates::Manager,
    maintenance: Option<crate::storage::Maintenance>,
    _changes: sitta_core::changes::ChangeSubscription,
}

impl Drop for AppHost {
    fn drop(&mut self) {
        // Stop workers before the host's file claim is released by field drop.
        // Explicit Shutdown reports failures; this is only the unwind fallback.
        if let Some(maintenance) = &self.maintenance {
            maintenance.request_stop();
        }
        if let Some(creation) = &mut self.creation {
            let _ = creation.stop();
        }
        self.cli_updates.stop();
        let _ = self.runtime.shutdown();
        self.maintenance.take();
        // A forked child may still hold this file description before exec.
        // Release the claim explicitly after our workers have joined.
        unsafe { libc::flock(self._claim.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl AppHost {
    pub(super) fn open(directory: &Path) -> Result<Self> {
        ensure!(
            directory.is_absolute(),
            "앱 저장 위치는 절대 경로여야 합니다"
        );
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
            unsafe { libc::flock(claim.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "이 저장소를 사용하는 Sitta 앱이 이미 실행 중입니다"
        );
        let config_path = directory.join("settings.json");
        let settings: Settings = if config_path.try_exists()? {
            ensure!(
                fs::metadata(&config_path)?.len() <= 1024 * 1024,
                "앱 설정 파일이 너무 큽니다"
            );
            serde_json::from_slice(&fs::read(config_path)?)?
        } else {
            Settings::default()
        };
        ensure!(
            settings.version == 1,
            "앱 설정에 더 새로운 Sitta 버전이 필요합니다"
        );
        let database = directory.join("tasks.sqlite");
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&database)?;
        let store = Store::open(&database)?;
        let reader = TimelineReader::open(&database)?;
        let runtime = TaskRuntime::new(&database, settings.runtime.clone())?;
        let changes = store.observe_changes(crate::bridge::changed);
        let maintenance = Some(crate::storage::Maintenance::start(
            directory.clone(),
            crate::bridge::changed,
        )?);
        let mut cli_updates = crate::cli_updates::Manager::new(&directory);
        if !cfg!(test) {
            cli_updates.check(settings.runtime.clients.clone(), false)?;
        }
        Ok(Self {
            cli_updates,
            _changes: changes,
            maintenance,
            directory,
            _claim: claim,
            settings,
            store,
            reader,
            runtime,
            view: None,
            closing: false,
            creation: None,
        })
    }

    fn save_settings(&self, settings: &Settings) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(settings)?;
        ensure!(bytes.len() <= 1024 * 1024, "앱 설정 파일이 너무 큽니다");
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("settings.json"))?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    fn home(&self, before: Option<i64>) -> Result<Value> {
        let overview = self.runtime.overview(before, 50)?;
        let usage = self.store.usage_windows()?;
        let mut policy = serde_json::to_value(&self.settings.runtime.policy)?;
        policy["windows"] = serde_json::to_value(self.settings.runtime.policy.windows())?;
        Ok(
            json!({ "tasks": overview.tasks, "response_needed": overview.response_needed, "usage": usage, "teams": self.store.teams()?,
            "default_team": self.store.default_team()?.reference,
            "clients": self.settings.runtime.clients, "catalog": self.settings.catalog,
            "projects": self.settings.projects, "project_modes": self.settings.project_modes,
            "policy": policy,
            "directory": self.directory, "closing": self.closing,
            "cli_updates": self.cli_updates.snapshot(&self.settings.runtime.clients, &self.settings.previous_clients, self.runtime.has_active_work()), "storage": self.maintenance.as_ref().map(|m|m.status()) }),
        )
    }

    fn crews(&self) -> Result<Value> {
        Ok(json!({
            "crews": self.store.crews()?,
            "models": self.settings.catalog,
            "default_team": self.store.default_team()?.reference,
        }))
    }

    fn connect(
        &mut self,
        client: Client,
        workspace: Option<&Path>,
        max_percent: f64,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<Value> {
        ensure!(
            !self.runtime.has_active_work(),
            "연결 설정을 바꾸기 전에 실행 중인 작업을 끝내거나 취소하세요"
        );
        ensure!(
            client.executable.is_absolute() && client.executable.is_file(),
            "CLI 실행 파일을 선택하세요"
        );
        for value in std::iter::once(&max_percent).chain(overrides.values()) {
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
        ensure!(workspace.is_dir(), "프로젝트 폴더를 선택하세요");
        let discovery = client.discover_with_credits(
            &mut self.store,
            &workspace,
            self.settings.runtime.policy.allow_claude_credits,
        )?;
        let catalog = discovery.capabilities();
        let observations = discovery.observations();
        ensure!(
            !catalog.is_empty(),
            "연결된 계정에서 지원 모델을 확인하지 못했습니다"
        );
        let provider = client.provider.identity().0;
        let mut next = self.settings.clone();
        next.runtime
            .clients
            .retain(|c| c.provider != client.provider);
        next.runtime.clients.push(client.clone());
        next.catalog.retain(|c| c.model.provider != provider);
        next.catalog.extend(catalog.clone());
        next.runtime
            .policy
            .models
            .retain(|p| p.model.provider != provider);
        for entry in catalog {
            let mut limits = vec![];
            for observation in observations {
                let bucket = &observation.bucket;
                if bucket.provider == entry.model.provider
                    && bucket.product == entry.model.product
                    && bucket.account == entry.model.account
                    && !limits
                        .iter()
                        .any(|limit: &QuotaLimit| limit.window == bucket.window)
                {
                    limits.push(QuotaLimit {
                        continue_until_reset: None,
                        window: bucket.window.clone(),
                        max_percent: overrides
                            .get(&bucket.window)
                            .copied()
                            .unwrap_or(max_percent),
                        max_age_ms: 60_000,
                    });
                }
            }
            // Empty/unknown quota stays unavailable. Core admission never
            // interprets missing windows as unused quota or enables API billing.
            next.runtime.policy.models.push(ModelPolicy {
                model: entry.model,
                allow_workspace_write: true,
                limits,
            });
        }
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let replacement =
            TaskRuntime::new(&self.directory.join("tasks.sqlite"), next.runtime.clone())?;
        self.save_settings(&next)?;
        self.view = None;
        self.runtime = replacement;
        self.settings = next;
        self.cli_updates.observed(&client, discovery.cli_version());
        if self
            .cli_updates
            .prepared(client.provider)
            .is_ok_and(|p| p.executable == client.executable)
        {
            self.cli_updates.applied(client.provider, &Ok(()));
        }
        self.cli_updates.prune(
            &self.settings.runtime.clients,
            &self.settings.previous_clients,
        );
        if !cfg!(test) {
            self.cli_updates
                .check(self.settings.runtime.clients.clone(), false)?;
        }
        Ok(json!({ "home": self.home(None)?, "observations": observations }))
    }

    fn switch_cli(&mut self, client: Client, expected_version: Option<&str>) -> Result<()> {
        ensure!(
            !self.runtime.has_active_work(),
            "실행 중인 작업을 마친 뒤 CLI를 적용하세요"
        );
        let old = self
            .settings
            .runtime
            .clients
            .iter()
            .find(|c| c.provider == client.provider)
            .cloned()
            .context("먼저 제공사 연결을 저장하세요")?;
        let workspace = self.directory.join("discovery");
        fs::create_dir_all(&workspace)?;
        let discovery = client.discover_with_credits(
            &mut self.store,
            &workspace,
            self.settings.runtime.policy.allow_claude_credits,
        )?;
        let version = discovery.cli_version().to_owned();
        ensure!(
            expected_version.is_none_or(|expected| expected == version),
            "다운로드 이후 CLI 버전이 바뀌었습니다. 다시 다운로드하세요"
        );
        let catalog = discovery.capabilities();
        let provider = client.provider.identity().0;
        let existing: Vec<_> = self
            .settings
            .catalog
            .iter()
            .filter(|m| m.model.provider == provider)
            .collect();
        ensure!(
            !catalog.is_empty()
                && catalog.iter().all(|m| existing
                    .iter()
                    .any(|old| old.model.account == m.model.account)),
            "로그인 계정이 달라 기존 연결을 유지합니다. 설정에서 계정을 확인하세요"
        );
        let mut next = self.settings.clone();
        next.runtime
            .clients
            .retain(|c| c.provider != client.provider);
        next.runtime.clients.push(client.clone());
        if old.executable != client.executable {
            next.previous_clients
                .retain(|c| c.provider != client.provider);
            next.previous_clients.push(old);
        }
        // Updating a runtime does not grant new spending or quota permissions.
        // Keep policies intact; expose only models that already have a policy.
        next.catalog.retain(|m| m.model.provider != provider);
        next.catalog.extend(catalog.into_iter().filter(|m| {
            next.runtime
                .policy
                .models
                .iter()
                .any(|p| p.model == m.model)
        }));
        ensure!(
            next.catalog.iter().any(|m| m.model.provider == provider),
            "기존 한도 설정으로 사용할 모델이 없습니다. 기존 연결을 유지합니다"
        );
        let replacement =
            TaskRuntime::new(&self.directory.join("tasks.sqlite"), next.runtime.clone())?;
        self.save_settings(&next)?;
        self.view = None;
        self.runtime = replacement;
        self.settings = next;
        self.cli_updates.observed(&client, &version);
        Ok(())
    }

    fn cli_status(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.cli_updates.snapshot(
            &self.settings.runtime.clients,
            &self.settings.previous_clients,
            self.runtime.has_active_work(),
        ))?)
    }

    fn apply_cli_update(&mut self, provider: Provider) -> Result<Value> {
        // A task may start after the UI observed idle. Leave the authorized
        // download queued instead of turning that race into an update failure.
        if self.runtime.has_active_work() {
            return self.home(None);
        }
        let result = (|| {
            let prepared = self.cli_updates.prepared(provider)?;
            let current = self
                .settings
                .runtime
                .clients
                .iter()
                .find(|c| c.provider == provider);
            ensure!(
                prepared.source.as_ref() == current.map(|c| &c.executable),
                "다운로드 중 연결이 바뀌었습니다. 다시 다운로드하세요"
            );
            self.switch_cli(
                Client {
                    provider,
                    executable: prepared.executable,
                },
                Some(&prepared.version),
            )
        })();
        self.cli_updates.applied(provider, &result);
        self.cli_updates.prune(
            &self.settings.runtime.clients,
            &self.settings.previous_clients,
        );
        result?;
        self.home(None)
    }

    fn set_claude_credits(&mut self, allowed: bool) -> Result<Value> {
        ensure!(
            !self.runtime.has_active_work(),
            "추가 크레딧 설정을 바꾸기 전에 실행 중인 작업을 끝내거나 취소하세요"
        );
        let mut next = self.settings.clone();
        if !allowed {
            // Revoking spending permission must work while the CLI is offline.
            // Retain advertised support, but make every Fast choice unavailable.
            for capability in next
                .catalog
                .iter_mut()
                .filter(|c| c.model.provider == "anthropic")
            {
                let advertised = capability.speeds.contains(&Speed::Fast)
                    || capability
                        .unavailable_speeds
                        .iter()
                        .any(|s| s.value == Speed::Fast);
                capability.speeds.retain(|s| *s != Speed::Fast);
                capability
                    .unavailable_speeds
                    .retain(|s| s.value != Speed::Fast);
                if advertised {
                    capability.unavailable_speeds.push(UnavailableSpeed {
                        value: Speed::Fast,
                        reason: SpeedUnavailableReason::CreditsNotAllowed,
                        provider_reason: None,
                    });
                }
            }
        } else if let Some(client) = next
            .runtime
            .clients
            .iter()
            .find(|c| c.provider == Provider::Claude)
        {
            let workspace = self.directory.join("discovery");
            fs::create_dir_all(&workspace)?;
            let discovery = client.discover_with_credits(&mut self.store, &workspace, allowed)?;
            next.catalog.retain(|c| c.model.provider != "anthropic");
            next.catalog.extend(discovery.capabilities());
        }
        next.runtime.policy.allow_claude_credits = allowed;
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.save_settings(&next)?;
        self.runtime.set_policy(next.runtime.policy.clone())?;
        self.settings = next;
        self.home(None)
    }

    /// Change saved ceilings without rediscovery. Running tasks keep working
    /// and admit their next model call or command under the new limits.
    fn set_limits(&mut self, provider: Provider, limits: &BTreeMap<String, f64>) -> Result<Value> {
        let provider = provider.identity().0;
        let mut next = self.settings.clone();
        let mut found = Vec::new();
        for model in &mut next.runtime.policy.models {
            if model.model.provider != provider {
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
            "이 계정이 보고하지 않은 한도 구간입니다"
        );
        next.runtime.policy.revision = format!(
            "desktop-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        self.save_settings(&next)?;
        self.runtime.set_policy(next.runtime.policy.clone())?;
        self.settings = next;
        self.home(None)
    }

    fn create_task(
        &mut self,
        project: PathBuf,
        mode: WorkspaceMode,
        base: String,
        request: String,
        selection: CrewSelection,
    ) -> Result<Value> {
        ensure!(
            !request.trim().is_empty() && request.len() <= 16 * 1024,
            "작업 요청은 1–16,384바이트로 입력하세요"
        );
        ensure!(base.len() <= 1024, "시작 브랜치 이름이 너무 깁니다");
        ensure!(
            self.creation
                .as_ref()
                .is_none_or(|c| c.response.is_some() && !c.control.snapshot().termination_uncertain),
            "작업 공간 생성이 진행 중입니다"
        );
        if let CrewSelection::Team { team } = &selection {
            let selected = self
                .store
                .teams()?
                .into_iter()
                .find(|t| t.reference == *team)
                .context("팀 구성이 바뀌었습니다. 다시 선택하세요")?;
            let role = selected
                .config
                .orchestrator
                .as_deref()
                .context("팀의 오케스트레이션 역할을 선택하세요")?;
            flow::ModelRequest::configured(&selected, role, None, &request, "사용자의 새 작업")?;
        }
        let project = project.canonicalize()?;
        ensure!(project.is_dir(), "프로젝트 폴더를 선택하세요");
        let mut next = self.settings.clone();
        next.projects.retain(|p| p != &project);
        next.projects.insert(0, project.clone());
        next.projects.truncate(20);
        let placement = if project.join(".git").exists() {
            WorkspaceMode::GitWorktree
        } else {
            WorkspaceMode::Current
        };
        next.project_modes.insert(project.clone(), placement);
        next.project_modes
            .retain(|path, _| next.projects.contains(path));
        self.save_settings(&next)?;
        self.settings = next;
        self.creation = Some(crate::task_creation::Creation::start(
            self.directory.join("tasks.sqlite"),
            project,
            base,
            request,
            selection,
        )?);
        let creation = self.creation.as_ref().unwrap();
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
                    .unwrap_or("작업 공간을 만들지 못했습니다")
            )
        }
    }

    fn activate_created(&mut self, task: Task, start: Option<GitStart>) -> Result<Value> {
        self.prepare(task.id)
            .with_context(|| format!("작업 {}은 저장됐지만 실행 준비에 실패했습니다", task.id))?;
        self.open_task(task.id)?;
        // Sending a new request runs it. A failed start keeps the saved task;
        // reopening a task never runs it.
        let run_error = self.run_current().err().map(|e| format!("{e:#}"));
        Ok(json!({ "task_id": task.id, "view": self.current(None)?,
            "home": self.home(None)?, "run_error": run_error, "git_start": start }))
    }

    fn stop_creation(&mut self, id: &str, fallback: bool) -> Result<Value> {
        let creation = self
            .creation
            .as_mut()
            .filter(|c| c.id == id)
            .context("작업 공간 생성 요청을 다시 확인하세요")?;
        ensure!(creation.response.is_none(), "이미 끝난 생성 요청입니다");
        ensure!(
            !creation.cancelled && !creation.fallback,
            "이미 중단을 요청했습니다"
        );
        creation.cancelled = !fallback;
        creation.fallback = fallback;
        creation.control.cancel();
        self.poll_creation(id)
    }

    fn poll_creation(&mut self, id: &str) -> Result<Value> {
        self.finish_creation(id, false)
    }

    fn finish_creation(&mut self, id: &str, wait: bool) -> Result<Value> {
        let creation = self
            .creation
            .as_ref()
            .filter(|c| c.id == id)
            .context("작업 공간 생성 요청을 다시 확인하세요")?;
        if let Some(response) = &creation.response {
            return Ok(response.clone());
        }
        if !wait && !creation.finished() {
            return Ok(
                json!({"operation_id": id, "state": if creation.cancelled || creation.fallback { "stopping" } else { "creating" }, "progress": creation.control.snapshot()}),
            );
        }
        let mut creation = self.creation.take().unwrap();
        let outcome = creation.join();
        let snapshot = creation.control.snapshot();
        let mut retained_task_id = outcome
            .as_ref()
            .ok()
            .map(|(t, _)| t.id)
            .or(snapshot.task_id);
        let result = (|| -> Result<Value> {
            ensure!(
                !snapshot.termination_uncertain,
                "생성 프로세스의 종료를 확인하지 못했습니다. 현재 폴더에서 시작할 수 없습니다"
            );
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
                    let summary = self.store.git_source_summary(&creation.project)?;
                    let task = self.store.create_task_with_crew(
                        &creation.request,
                        &creation.project,
                        &creation.crew,
                    )?;
                    retained_task_id = Some(task.id);
                    let mut response = self.activate_created(task, None)?;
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
                Ok(
                    json!({"operation_id": id, "state": "ready", "result": self.activate_created(task, start)?}),
                )
            }
        })();
        let response = match result {
            Ok(value) => value,
            Err(error) => {
                json!({"operation_id": id, "state": "failed", "error": format!("{error:#}"), "retained_task_id": retained_task_id, "stop_confirmed": !snapshot.termination_uncertain})
            }
        };
        creation.response = Some(response.clone());
        self.creation = Some(creation);
        Ok(response)
    }

    fn delivery_status(&mut self, task_id: i64, session: &str) -> Result<Value> {
        self.check_view(task_id, session)?;
        let location = self.store.workspace_location(task_id)?;
        let control = self
            .view
            .as_ref()
            .context("작업을 선택하세요")?
            .1
            .snapshot()?;
        let blocked_reason = if control.recovering || control.recovery.is_some() {
            Some("cleanup_required")
        } else if control.pending.is_some()
            || control.question.is_some()
            || control.limit_question.is_some()
        {
            Some("question_pending")
        } else if control.running || control.cancelling || control.pending_messages > 0 {
            Some("working")
        } else {
            None
        };
        let git = if blocked_reason.is_none() && location.mode == WorkspaceKind::GitWorktree {
            Some(self.store.git_delivery_status(task_id)?)
        } else {
            None
        };
        let conflict = git
            .as_ref()
            .is_some_and(|g| g.operation_in_progress || g.changes.iter().any(|f| f.conflicted));
        Ok(json!({"workspace": location, "git": git,
            "actions": {"publish_review": git.is_some() && !conflict, "bring_back": git.is_some() && !conflict && location.base_branch.is_some(), "resolve_conflicts": conflict},
            "blocked_reason": blocked_reason, "remote_status": "unknown"}))
    }

    fn deliver_task(
        &mut self,
        task_id: i64,
        session: String,
        message_id: String,
        intent: DeliveryIntent,
    ) -> Result<Value> {
        let status = self.delivery_status(task_id, &session)?;
        let key = match intent {
            DeliveryIntent::PublishReview => "publish_review",
            DeliveryIntent::BringBack => "bring_back",
            DeliveryIntent::ResolveConflicts => "resolve_conflicts",
        };
        ensure!(
            status["actions"][key] == true,
            "현재 작업에서는 이 결과 반영 요청을 사용할 수 없습니다"
        );
        let text = match intent {
            DeliveryIntent::PublishReview => "이 작업의 결과를 검토받을 수 있도록 PR로 게시해 주세요. 실제 로컬·원격 상태와 검증 결과를 확인하고 필요한 커밋과 푸시를 진행해 주세요.".to_owned(),
            DeliveryIntent::BringBack => format!("이 작업의 결과를 시작 브랜치({})에 반영해 주세요. 원본의 미커밋 변경과 다른 작업을 보존하고, 충돌이나 권한 제한이 있으면 확인해 주세요.", status["workspace"]["base_reference"].as_str().or_else(|| status["workspace"]["base_branch"].as_str()).unwrap()),
            DeliveryIntent::ResolveConflicts => "이 작업의 결과 반영 중 생긴 충돌을 확인하고 해결해 주세요. 양쪽 변경의 의도를 보존하고 해결 후 검증해 주세요.".to_owned(),
        };
        self.view
            .as_mut()
            .context("작업을 선택하세요")?
            .1
            .apply(interactive::Action::Message {
                session,
                message_id,
                text,
                reply_to: None,
            })?;
        self.current(None)
    }

    fn ensure_creation_released(&self, task_id: i64) -> Result<()> {
        // Read after commit before inspecting the reservation that the worker
        // records before commit; an unpublished task cannot pass this check.
        self.store.task(task_id)?;
        ensure!(
            self.creation.as_ref().is_none_or(|creation| {
                let progress = creation.control.snapshot();
                progress.task_id != Some(task_id)
                    || (creation.response.is_some() && !progress.termination_uncertain)
            }),
            "작업 공간 생성 결과를 먼저 확인하세요"
        );
        Ok(())
    }

    fn prepare(&mut self, task_id: i64) -> Result<()> {
        self.ensure_creation_released(task_id)?;
        let task = self.store.task(task_id)?;
        ensure!(
            self.store.workflow(task_id)?.is_none(),
            "이미 실행이 준비된 작업입니다"
        );
        let team = self
            .store
            .execution_snapshot(task.team.context("작업의 팀이 없습니다")?)?;
        let role = team
            .config
            .orchestrator
            .as_deref()
            .context("팀의 오케스트레이션 역할을 선택하세요")?;
        let bootstrap = flow::ModelRequest::configured(
            &team,
            role,
            None,
            task.request,
            "사용자가 선택한 팀 구성으로 작업을 준비했습니다",
        )?;
        self.store.start_workflow(task_id, bootstrap)?;
        Ok(())
    }

    fn open_task(&mut self, task_id: i64) -> Result<Value> {
        self.ensure_creation_released(task_id)?;
        if let Some(question) = self.store.limit_question(task_id)? {
            let models = self
                .settings
                .catalog
                .iter()
                .filter(|c| c.model != question.model);
            if question.models.iter().ne(models) {
                let revision = self
                    .store
                    .workflow(task_id)?
                    .context("작업 실행 정보를 찾을 수 없습니다")?
                    .revision;
                self.store
                    .refresh_limit_models(task_id, revision, &self.settings.catalog)?;
            }
        }
        let controller = self.runtime.open_task(task_id)?;
        self.view = Some((task_id, controller));
        self.current(None)
    }

    fn run_current(&mut self) -> Result<()> {
        let (_, controller) = self.view.as_mut().context("작업을 선택하세요")?;
        let snapshot = controller.snapshot()?;
        controller.apply(interactive::Action::Run {
            session: snapshot.session,
            revision: snapshot.revision,
            workflow_revision: snapshot.workflow_revision,
        })
    }

    fn current(&self, cursor: Option<&TimelineCursor>) -> Result<Value> {
        let (task_id, controller) = self.view.as_ref().context("작업을 선택하세요")?;
        Ok(
            json!({ "control": controller.snapshot()?, "report": self.store.report(*task_id)?, "workspace": self.store.workspace_location(*task_id)?, "storage": self.maintenance.as_ref().map(|m|m.status()), "timeline": match cursor { Some(cursor) => self.reader.page(*task_id, Some(cursor), 100)?, None => self.reader.history(*task_id, None, 100)? } }),
        )
    }

    fn check_view(&self, task_id: i64, session: &str) -> Result<()> {
        let (id, controller) = self.view.as_ref().context("작업 화면을 다시 여세요")?;
        ensure!(
            *id == task_id && controller.snapshot()?.session == session,
            "작업 화면이 바뀌었습니다. 다시 불러오세요"
        );
        Ok(())
    }

    pub(super) fn dispatch(&mut self, request: Request) -> Result<Value> {
        if matches!(request, Request::Shutdown {}) {
            self.closing = true;
            if let Some(maintenance) = &self.maintenance {
                maintenance.request_stop();
            }
            let creation_task = match &mut self.creation {
                Some(creation) => creation.stop(),
                None => Ok(None),
            };
            self.cli_updates.stop();
            // Stop existing executions even if creation termination is uncertain.
            // A current-folder creation may share their workspace, so defer its
            // trash transition until cancellation has been durably saved.
            let runtime_stopped = self.runtime.shutdown();
            let task_id = creation_task?;
            runtime_stopped?;
            if let Some(task_id) = task_id {
                self.store.trash_task(task_id)?;
            }
            self.creation = None;
            self.view = None;
            self.maintenance.take();
            return Ok(json!({ "stopped": true }));
        }
        ensure!(
            !self.closing,
            "앱 종료가 진행 중입니다. 종료를 다시 시도하세요"
        );
        match request {
            Request::Open { .. } | Request::Shutdown {} => bail!("앱이 이미 열려 있습니다"),
            Request::Home { before } => self.home(before),
            Request::Storage {} => Ok(serde_json::to_value(
                self.maintenance.as_ref().map(|m| m.status()),
            )?),
            Request::Trash { before } => {
                Ok(json!({"tasks": self.store.trashed_tasks(before, 50)?}))
            }
            Request::TrashTask { task_id } => {
                self.ensure_creation_released(task_id)?;
                self.runtime.close_task(task_id)?;
                if self.view.as_ref().is_some_and(|(id, _)| *id == task_id) {
                    self.view = None;
                }
                self.store.trash_task(task_id)?;
                self.home(None)
            }
            Request::RestoreTask { task_id } => {
                self.store.restore_task(task_id)?;
                self.home(None)
            }
            Request::History {
                task_id,
                session,
                before,
            } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.reader.history(task_id, before, 100)?,
                )?)
            }

            Request::Connect {
                client,
                workspace,
                max_percent,
                limits,
            } => self.connect(client, workspace.as_deref(), max_percent, &limits),
            Request::CliUpdates {} => self.cli_status(),
            Request::VerifyCliConnection { provider } => {
                let client = self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| c.provider == provider)
                    .cloned()
                    .context("먼저 제공사를 연결하세요")?;
                self.switch_cli(client, None)?;
                self.home(None)
            }
            Request::PrepareCliLogin { provider } => {
                ensure!(
                    !self.runtime.has_active_work(),
                    "실행 중인 작업이 끝난 뒤 로그인하세요"
                );
                let current = self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| c.provider == provider);
                let launcher = self.cli_updates.login_launcher(provider, current)?;
                Ok(json!({ "path": launcher }))
            }
            Request::DiscardCliUpdate { provider } => {
                self.cli_updates.discard(provider)?;
                self.cli_updates.prune(
                    &self.settings.runtime.clients,
                    &self.settings.previous_clients,
                );
                self.cli_status()
            }
            Request::CancelCliUpdate {} => {
                self.cli_updates.cancel();
                self.cli_status()
            }
            Request::CheckCliUpdates { force } => {
                self.cli_updates
                    .check(self.settings.runtime.clients.clone(), force)?;
                self.cli_status()
            }
            Request::InstallCliUpdate { provider, version } => {
                let source = self
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .find(|c| c.provider == provider)
                    .map(|c| c.executable.clone());
                self.cli_updates.install(provider, &version, source)?;
                self.cli_status()
            }
            Request::ApplyCliUpdate { provider } => self.apply_cli_update(provider),
            Request::RollbackCliUpdate { provider } => {
                let previous = self
                    .settings
                    .previous_clients
                    .iter()
                    .find(|c| c.provider == provider)
                    .cloned()
                    .context("이전 CLI 연결이 없습니다")?;
                self.cli_updates.discard(provider)?;
                self.switch_cli(previous, None)?;
                self.cli_updates.prune(
                    &self.settings.runtime.clients,
                    &self.settings.previous_clients,
                );
                self.home(None)
            }
            Request::SetClaudeCredits { allowed } => self.set_claude_credits(allowed),
            Request::SetLimits { provider, limits } => self.set_limits(provider, &limits),
            Request::ProjectInfo { project } => Ok(json!({
                "git": self.store.git_source_summary(&project)?,
            })),
            Request::Crews {} => self.crews(),
            Request::Roles {} => {
                Ok(json!({ "roles": self.store.roles()?, "models": self.settings.catalog }))
            }
            Request::RecommendRoles { model, effort } => {
                let workspace = self.directory.join("role-recommendations");
                fs::create_dir_all(&workspace)?;
                let task = self.store.create_role_recommendation_task(
                    &workspace,
                    model,
                    effort,
                    &self.settings.catalog,
                )?;
                self.prepare(task.id)?;
                self.open_task(task.id)?;
                let run_error = self.run_current().err().map(|e| format!("{e:#}"));
                Ok(
                    json!({ "task_id": task.id, "view": self.current(None)?, "home": self.home(None)?, "run_error": run_error }),
                )
            }
            Request::RoleRecommendations { task_id } => Ok(serde_json::to_value(
                self.store
                    .role_recommendations(task_id, &self.settings.catalog)?,
            )?),
            Request::ApplyRoleRecommendation {
                task_id,
                revision,
                role,
            } => Ok(serde_json::to_value(
                self.store.apply_role_recommendation(
                    task_id,
                    revision,
                    role,
                    &self.settings.catalog,
                )?,
            )?),
            Request::Teams {} => Ok(serde_json::to_value(self.store.teams()?)?),
            Request::CreateRole { definition } => Ok(serde_json::to_value(
                self.store.create_role(definition, &self.settings.catalog)?,
            )?),
            Request::UpdateRole {
                expected,
                definition,
            } => Ok(serde_json::to_value(self.store.update_role(
                expected,
                definition,
                &self.settings.catalog,
            )?)?),
            Request::DeleteRole { expected } => {
                self.store.delete_role(expected)?;
                self.crews()
            }
            Request::DeleteTeam {
                expected,
                replacement_default,
            } => {
                self.store.delete_team(expected, replacement_default)?;
                self.crews()
            }
            Request::UpdateRoleTeam {
                expected,
                bindings,
                planner,
            } => Ok(serde_json::to_value(self.store.update_role_team(
                expected,
                &bindings,
                planner,
                &self.settings.catalog,
            )?)?),
            Request::CreateRoleTeam {
                name,
                bindings,
                planner,
            } => {
                ensure!(name.len() <= 256, "팀 이름은 256바이트 이내로 입력하세요");
                Ok(serde_json::to_value(self.store.create_role_team(
                    name,
                    &bindings,
                    planner,
                    &self.settings.catalog,
                )?)?)
            }
            Request::SetRoleModel {
                expected,
                role,
                model,
            } => Ok(serde_json::to_value(self.store.set_role_model(
                expected,
                role,
                model,
                &self.settings.catalog,
            )?)?),
            Request::SetRoleSpeed {
                expected,
                role,
                speed,
            } => Ok(serde_json::to_value(self.store.set_role_speed(
                expected,
                role,
                speed,
                &self.settings.catalog,
            )?)?),
            Request::SetRoleExecution {
                expected,
                role,
                model,
                effort,
                speed,
            } => Ok(serde_json::to_value(
                self.store.set_role_execution_with_speed(
                    expected,
                    role,
                    model,
                    effort,
                    speed,
                    &self.settings.catalog,
                )?,
            )?),
            Request::TaskExecution { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.task_execution_snapshot(task_id)?,
                )?)
            }
            Request::ConfigureTeam {
                expected,
                model,
                effort,
            } => {
                ExecutionSelection::resolve(
                    ExecutionPreferences {
                        speed: Default::default(),
                        model: Preference::Fixed(model.clone()),
                        effort: Preference::Fixed(effort.clone()),
                    },
                    &model,
                    effort.clone(),
                    "사용자의 팀 모델 선택",
                    &self.settings.catalog,
                )?;
                let mut team = self.store.execution_snapshot(expected)?;
                team.config.preferences = ExecutionPreferences {
                    speed: Default::default(),
                    model: Preference::Fixed(model),
                    effort: Preference::Fixed(effort),
                };
                // The existing team editor configures unconfigured starter roles
                // through shared team values until the role editor is available.
                for role in &mut team.config.roles {
                    if role.inherits_role_model && role.execution.model == Some(Preference::Sitta) {
                        role.execution.model = None;
                        role.inherits_role_model = false;
                    }
                    if role.inherits_role_effort && role.execution.effort == Some(Preference::Sitta)
                    {
                        role.execution.effort = None;
                        role.inherits_role_effort = false;
                    }
                }
                for role in &team.config.roles {
                    let (model, effort) = team.config.configured_execution(&role.id, None)?;
                    ExecutionSelection::resolve(
                        team.config.execution_preferences(&role.id, None)?,
                        &model,
                        effort,
                        "사용자의 크루 실행값",
                        &self.settings.catalog,
                    )?;
                }
                self.store.update_team(expected, team.config)?;
                self.home(None)
            }
            Request::CopyTeam { source, name } => {
                ensure!(name.len() <= 256, "팀 이름은 256바이트 이내로 입력하세요");
                self.store.copy_team(source, name)?;
                self.home(None)
            }
            Request::DefaultTeam { id } => {
                self.store.set_default_team(id)?;
                self.home(None)
            }
            Request::CreateTask {
                project,
                mode,
                base,
                team,
                request,
            } => self.create_task(project, mode, base, request, CrewSelection::Team { team }),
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
            Request::DeliveryStatus { task_id, session } => self.delivery_status(task_id, &session),
            Request::DeliverTask {
                task_id,
                session,
                message_id,
                intent,
            } => self.deliver_task(task_id, session, message_id, intent),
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
                cursor,
                state_only,
            } => {
                self.check_view(task_id, &session)?;
                if state_only == Some(true) {
                    Ok(
                        json!({"control": self.view.as_ref().context("작업을 선택하세요")?.1.snapshot()?, "report": self.store.report(task_id)?, "storage": self.maintenance.as_ref().map(|m|m.status())}),
                    )
                } else {
                    self.current(cursor.as_ref())
                }
            }
            Request::Action { task_id, action } => {
                let (id, controller) = self.view.as_mut().context("작업을 선택하세요")?;
                ensure!(*id == task_id, "작업 화면이 바뀌었습니다");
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
        }
    }
}

fn ensure_percent(value: f64) -> Result<()> {
    ensure!(
        value.is_finite() && value > 0.0 && value <= 100.0,
        "사용률 상한은 0보다 크고 100 이하여야 합니다"
    );
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
