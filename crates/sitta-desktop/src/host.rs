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
    SetLimits {
        provider: Provider,
        limits: BTreeMap<String, f64>,
    },
    ProjectInfo {
        project: PathBuf,
    },
    Roles {},
    Teams {},
    CreateRole {
        definition: RoleDefinition,
    },
    UpdateRole {
        expected: RoleRef,
        definition: RoleDefinition,
    },
    CreateRoleTeam {
        name: String,
        bindings: Vec<RoleBinding>,
        planner: Option<i64>,
    },
    SetRoleModel {
        expected: TeamRef,
        role: i64,
        model: Option<ModelId>,
    },
    SetRoleExecution {
        expected: TeamRef,
        role: i64,
        model: Option<ModelId>,
        effort: Option<Effort>,
    },
    TaskExecution {
        task_id: i64,
        session: String,
    },
    ConfigureTeam {
        expected: TeamRef,
        model: ModelId,
        effort: Effort,
    },
    CopyTeam {
        source: TeamRef,
        name: String,
    },
    DefaultTeam {
        id: i64,
    },
    CreateTask {
        project: PathBuf,
        mode: WorkspaceMode,
        base: String,
        team: TeamRef,
        request: String,
    },
    CreateTaskWithRoles {
        project: PathBuf,
        mode: WorkspaceMode,
        base: String,
        roles: Vec<RoleRef>,
        planner: Option<i64>,
        request: String,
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

enum TaskSelection {
    Team(TeamRef),
    Roles {
        roles: Vec<RoleRef>,
        planner: Option<i64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WorkspaceMode {
    Current,
    GitWorktree,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    runtime: RuntimeConfig,
    catalog: Vec<ModelCapabilities>,
    projects: Vec<PathBuf>,
    /// The workspace mode last chosen for each project, preselected next time.
    #[serde(default)]
    project_modes: BTreeMap<PathBuf, WorkspaceMode>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            runtime: RuntimeConfig {
                clients: vec![],
                policy: Policy {
                    revision: "desktop-unconfigured".into(),
                    models: vec![],
                },
            },
            catalog: vec![],
            projects: vec![],
            project_modes: BTreeMap::new(),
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
        Ok(Self {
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
        let tasks = self
            .store
            .tasks(before, 50)?
            .into_iter()
            .map(|task| -> Result<Value> {
                Ok(json!({
                    "id": task.id, "request": task.request.chars().take(180).collect::<String>(),
                    "workspace": task.workspace, "state": task.state, "team": task.team,
                    "prepared": self.store.workflow(task.id)?.is_some(),
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({ "tasks": tasks, "teams": self.store.teams()?,
            "default_team": self.store.default_team()?.reference,
            "clients": self.settings.runtime.clients, "catalog": self.settings.catalog,
            "projects": self.settings.projects, "project_modes": self.settings.project_modes,
            "policy": self.settings.runtime.policy,
            "directory": self.directory, "closing": self.closing, "storage": self.maintenance.as_ref().map(|m|m.status()) }))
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
        let (catalog, observations) = match client.provider {
            Provider::Codex => {
                let d =
                    codex::CodexDiscovery::read(&mut self.store, &client.executable, &workspace)?;
                (d.capabilities(), d.quota.observations)
            }
            Provider::Claude => {
                let d =
                    claude::ClaudeDiscovery::read(&mut self.store, &client.executable, &workspace)?;
                (d.capabilities(), d.quota.observations)
            }
            Provider::Gemini => {
                let d = gemini::GeminiDiscovery::read(&mut self.store, &client.executable)?;
                (d.capabilities(), d.quota.observations)
            }
        };
        ensure!(
            !catalog.is_empty(),
            "연결된 계정에서 지원 모델을 확인하지 못했습니다"
        );
        let provider = provider_name(client.provider);
        let mut next = self.settings.clone();
        next.runtime
            .clients
            .retain(|c| c.provider != client.provider);
        next.runtime.clients.push(client);
        next.catalog.retain(|c| c.model.provider != provider);
        next.catalog.extend(catalog.clone());
        next.runtime
            .policy
            .models
            .retain(|p| p.model.provider != provider);
        for entry in catalog {
            let mut limits = vec![];
            for observation in &observations {
                let bucket = &observation.bucket;
                if bucket.provider == entry.model.provider
                    && bucket.product == entry.model.product
                    && bucket.account == entry.model.account
                    && !limits
                        .iter()
                        .any(|limit: &QuotaLimit| limit.window == bucket.window)
                {
                    limits.push(QuotaLimit {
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
        Ok(json!({ "home": self.home(None)?, "observations": observations }))
    }

    /// Change saved ceilings without rediscovery. Running tasks keep working
    /// and admit their next model call or command under the new limits.
    fn set_limits(&mut self, provider: Provider, limits: &BTreeMap<String, f64>) -> Result<Value> {
        let provider = provider_name(provider);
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
        selection: TaskSelection,
    ) -> Result<Value> {
        ensure!(
            !request.trim().is_empty() && request.len() <= 16 * 1024,
            "작업 요청은 1–16,384바이트로 입력하세요"
        );
        if mode == WorkspaceMode::GitWorktree {
            ensure!(
                !base.trim().is_empty() && base.len() <= 1024,
                "작업을 시작할 Git 기준을 입력하세요"
            );
        }
        if let TaskSelection::Team(team) = &selection {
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
        next.project_modes.insert(project.clone(), mode);
        next.project_modes
            .retain(|path, _| next.projects.contains(path));
        self.save_settings(&next)?;
        self.settings = next;
        let task = match (mode, &selection) {
            (WorkspaceMode::Current, TaskSelection::Team(team)) => self
                .store
                .create_task_with_team(&request, &project, Some(team.id))?,
            (WorkspaceMode::GitWorktree, TaskSelection::Team(team)) => self
                .store
                .create_git_task_with_team(&request, &project, &base, Some(team.id))?,
            (WorkspaceMode::Current, TaskSelection::Roles { roles, planner }) => self
                .store
                .create_task_with_roles(&request, &project, roles, *planner)?,
            (WorkspaceMode::GitWorktree, TaskSelection::Roles { roles, planner }) => self
                .store
                .create_git_task_with_roles(&request, &project, &base, roles, *planner)?,
        };
        if let TaskSelection::Team(team) = selection {
            ensure!(
                task.team == Some(team),
                "생성 중 팀이 바뀌었습니다. 저장된 작업의 팀을 확인하세요"
            );
        }
        self.prepare(task.id)
            .with_context(|| format!("작업 {}은 저장됐지만 실행 준비에 실패했습니다", task.id))?;
        self.open_task(task.id)?;
        // Sending a new request runs it. A failed start keeps the saved task;
        // reopening a task never runs it.
        let run_error = self.run_current().err().map(|e| format!("{e:#}"));
        Ok(json!({ "task_id": task.id, "view": self.current(None)?,
            "home": self.home(None)?, "run_error": run_error }))
    }

    fn prepare(&mut self, task_id: i64) -> Result<()> {
        let task = self.store.task(task_id)?;
        ensure!(
            self.store.workflow(task_id)?.is_none(),
            "이미 실행이 준비된 작업입니다"
        );
        let team = self
            .store
            .team_revision(task.team.context("작업의 팀이 없습니다")?)?;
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
            json!({ "control": controller.snapshot()?, "storage": self.maintenance.as_ref().map(|m|m.status()), "timeline": match cursor { Some(cursor) => self.reader.page(*task_id, Some(cursor), 100)?, None => self.reader.history(*task_id, None, 100)? } }),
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
            self.runtime.shutdown()?;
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
            Request::SetLimits { provider, limits } => self.set_limits(provider, &limits),
            Request::ProjectInfo { project } => Ok(json!({
                "git": self.store.git_source_summary(&project)?,
            })),
            Request::Roles {} => {
                Ok(json!({ "roles": self.store.roles()?, "models": self.settings.catalog }))
            }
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
            Request::SetRoleExecution {
                expected,
                role,
                model,
                effort,
            } => Ok(serde_json::to_value(self.store.set_role_execution(
                expected,
                role,
                model,
                effort,
                &self.settings.catalog,
            )?)?),
            Request::TaskExecution { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(
                    self.store.task_execution_team(task_id)?,
                )?)
            }
            Request::ConfigureTeam {
                expected,
                model,
                effort,
            } => {
                ExecutionSelection::resolve(
                    ExecutionPreferences {
                        model: Preference::Fixed(model.clone()),
                        effort: Preference::Fixed(effort.clone()),
                    },
                    &model,
                    effort.clone(),
                    "사용자의 팀 모델 선택",
                    &self.settings.catalog,
                )?;
                let mut team = self.store.team_revision(expected)?;
                team.config.preferences = ExecutionPreferences {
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
            } => self.create_task(project, mode, base, request, TaskSelection::Team(team)),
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
                TaskSelection::Roles { roles, planner },
            ),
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
                        json!({"control": self.view.as_ref().context("작업을 선택하세요")?.1.snapshot()?, "storage": self.maintenance.as_ref().map(|m|m.status())}),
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
                if self.store.git_workspace(task_id)?.is_some() {
                    Ok(serde_json::to_value(self.store.git_diff(task_id)?)?)
                } else {
                    Ok(serde_json::to_value(
                        self.store.current_folder_changes(task_id)?,
                    )?)
                }
            }
        }
    }
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "openai",
        Provider::Claude => "anthropic",
        Provider::Gemini => "google",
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
