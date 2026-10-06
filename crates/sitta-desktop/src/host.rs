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
        workspace: PathBuf,
        max_percent: f64,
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
    Diff {
        task_id: i64,
        session: String,
    },
    Shutdown {},
}

#[derive(Deserialize)]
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
            "projects": self.settings.projects,
            "directory": self.directory, "closing": self.closing, "storage": self.maintenance.as_ref().map(|m|m.status()) }))
    }

    fn connect(&mut self, client: Client, workspace: &Path, max_percent: f64) -> Result<Value> {
        ensure!(
            !self.runtime.has_active_work(),
            "연결 설정을 바꾸기 전에 실행 중인 작업을 끝내거나 취소하세요"
        );
        ensure!(
            client.executable.is_absolute() && client.executable.is_file(),
            "CLI 실행 파일을 선택하세요"
        );
        ensure!(
            max_percent.is_finite() && max_percent > 0.0 && max_percent <= 100.0,
            "사용률 상한은 0보다 크고 100 이하여야 합니다"
        );
        let workspace = workspace.canonicalize()?;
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
        let provider = match client.provider {
            Provider::Codex => "openai",
            Provider::Claude => "anthropic",
            Provider::Gemini => "google",
        };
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
                        max_percent,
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
        let controller = self.runtime.open_task(task_id)?;
        self.view = Some((task_id, controller));
        self.current(None)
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
            } => self.connect(client, &workspace, max_percent),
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
            } => {
                ensure!(
                    !request.trim().is_empty() && request.len() <= 16 * 1024,
                    "작업 요청은 1–16,384바이트로 입력하세요"
                );
                let selected = self
                    .store
                    .teams()?
                    .into_iter()
                    .find(|t| t.reference == team)
                    .context("팀 구성이 바뀌었습니다. 다시 선택하세요")?;
                let role = selected
                    .config
                    .orchestrator
                    .as_deref()
                    .context("팀의 오케스트레이션 역할을 선택하세요")?;
                flow::ModelRequest::configured(
                    &selected,
                    role,
                    None,
                    &request,
                    "사용자의 새 작업",
                )?;
                let project = project.canonicalize()?;
                ensure!(project.is_dir(), "프로젝트 폴더를 선택하세요");
                let mut next = self.settings.clone();
                next.projects.retain(|p| p != &project);
                next.projects.insert(0, project.clone());
                next.projects.truncate(20);
                self.save_settings(&next)?;
                self.settings = next;
                let task = match mode {
                    WorkspaceMode::Current => {
                        self.store
                            .create_task_with_team(&request, &project, Some(team.id))?
                    }
                    WorkspaceMode::GitWorktree => {
                        ensure!(
                            !base.trim().is_empty() && base.len() <= 1024,
                            "작업을 시작할 Git 기준을 입력하세요"
                        );
                        self.store.create_git_task_with_team(
                            &request,
                            &project,
                            &base,
                            Some(team.id),
                        )?
                    }
                };
                ensure!(
                    task.team == Some(team),
                    "생성 중 팀이 바뀌었습니다. 저장된 작업의 팀을 확인하세요"
                );
                self.prepare(task.id).with_context(|| {
                    format!("작업 {}은 저장됐지만 실행 준비에 실패했습니다", task.id)
                })?;
                Ok(
                    json!({ "task_id": task.id, "view": self.open_task(task.id)?, "home": self.home(None)? }),
                )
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
            Request::Diff { task_id, session } => {
                self.check_view(task_id, &session)?;
                Ok(serde_json::to_value(self.store.git_diff(task_id)?)?)
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
