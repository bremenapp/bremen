pub(crate) mod codex_runtime;
use anyhow::{ensure, Context, Result};
use sitta_core::{claude::*, codex::*, gemini::*, *};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Codex,
    Gemini,
    Claude,
}
pub const PROVIDERS: [Provider; 3] = [Provider::Codex, Provider::Gemini, Provider::Claude];
// Two opposite cycles share the middle Codex attempt: all six directed edges.
pub const ROUTE: [Provider; 7] = [
    Provider::Codex,
    Provider::Gemini,
    Provider::Claude,
    Provider::Codex,
    Provider::Claude,
    Provider::Gemini,
    Provider::Codex,
];
impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Claude => "claude",
        }
    }
    pub fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => ("openai", "codex"),
            Self::Gemini => ("google", "antigravity-cli"),
            Self::Claude => ("anthropic", "claude-code"),
        }
    }
}

pub struct Client {
    pub provider: Provider,
    pub executable: PathBuf,
    pub model: String,
}
impl Client {
    pub fn live(provider: Provider) -> Result<Self> {
        let prefix = format!("SITTA_{}", provider.name().to_uppercase());
        Ok(Self {
            provider,
            executable: std::env::var_os(format!("{prefix}_BIN"))
                .with_context(|| format!("set {prefix}_BIN explicitly"))?
                .into(),
            model: std::env::var(format!("{prefix}_MODEL"))
                .with_context(|| format!("set {prefix}_MODEL explicitly"))?,
        })
    }
    pub fn discover(&self, store: &mut Store, workspace: &Path) -> Result<Discovery> {
        match self.provider {
            Provider::Codex => {
                CodexDiscovery::read(store, &self.executable, workspace).map(Discovery::Codex)
            }
            Provider::Gemini => {
                GeminiDiscovery::read(store, &self.executable).map(Discovery::Gemini)
            }
            Provider::Claude => {
                ClaudeDiscovery::read(store, &self.executable, workspace).map(Discovery::Claude)
            }
        }
    }
}

pub enum Discovery {
    Codex(CodexDiscovery),
    Gemini(GeminiDiscovery),
    Claude(ClaudeDiscovery),
}
impl Discovery {
    fn account(&self) -> &str {
        match self {
            Self::Codex(d) => &d.account,
            Self::Gemini(d) => &d.account,
            Self::Claude(d) => &d.account,
        }
    }
    pub fn observations(&self) -> &[QuotaObservation] {
        match self {
            Self::Codex(d) => &d.quota.observations,
            Self::Gemini(d) => &d.quota.observations,
            Self::Claude(d) => &d.quota.observations,
        }
    }
    pub fn assignment(&self, client: &Client) -> Assignment {
        let (provider, product) = client.provider.identity();
        Assignment {
            purpose: None,
            model: ModelId {
                provider: provider.into(),
                product: product.into(),
                account: self.account().into(),
                model: client.model.clone(),
            },
            selection: Some(ExecutionSelection {
                preferences: ExecutionPreferences {
                    model: Preference::Sitta,
                    effort: if client.provider == Provider::Gemini {
                        Preference::Sitta
                    } else {
                        Preference::Fixed("low".into())
                    },
                },
                effort: if client.provider == Provider::Gemini {
                    Effort::ModelDefined
                } else {
                    Effort::Level("low".into())
                },
                reason: "handoff fixture selects an explicit route".into(),
            }),
            role: "implementation".into(),
            team: None,
            billing: Billing::Subscription,
            writes_workspace: true,
        }
    }
    fn policy(&self, client: &Client) -> Policy {
        let assignment = self.assignment(client);
        // Explicit test policy, not a product default or an exact spending cap.
        Policy {
            revision: "provider-handoff-fixture".into(),
            models: vec![ModelPolicy {
                model: assignment.model.clone(),
                allow_workspace_write: true,
                limits: self
                    .observations()
                    .iter()
                    .filter(|o| o.bucket.product == assignment.model.product)
                    .map(|o| QuotaLimit {
                        continue_until_reset: None,
                        window: o.bucket.window.clone(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    })
                    .collect(),
            }],
        }
    }
    pub fn check_quota(&self, client: &Client) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        let policy = self.policy(client);
        let assignment = self.assignment(client);
        match self {
            Self::Codex(d) => d.quota.authorize(&assignment, &policy, now),
            Self::Claude(d) => d.quota.authorize(&assignment, &policy, now),
            Self::Gemini(d) => d.quota.authorize(&assignment, &policy, now),
        }
    }
    pub fn admit(&self, store: &mut Store, task: i64, client: &Client) -> Result<Attempt> {
        self.check_quota(client)?;
        store.start_attempt(
            task,
            self.assignment(client),
            &self.policy(client),
            self.observations(),
            "handoff contract test",
        )
    }
    pub fn connect(&self, store: &mut Store, attempt: i64) -> Result<Session> {
        match self {
            Self::Codex(d) => {
                CodexAttempt::connect(store, attempt, d).map(|s| Session::Codex(Box::new(s)))
            }
            Self::Gemini(d) => {
                GeminiAttempt::connect(store, attempt, d).map(|s| Session::Gemini(Box::new(s)))
            }
            Self::Claude(d) => {
                ClaudeAttempt::connect(store, attempt, d).map(|s| Session::Claude(Box::new(s)))
            }
        }
    }
}

// Test-only dispatch. The product does not need a new scheduler or model call
// merely to prove that its existing adapters share the handoff contract.
pub enum Session {
    Codex(Box<CodexAttempt>),
    Gemini(Box<GeminiAttempt>),
    Claude(Box<ClaudeAttempt>),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Terminal {
    Completed,
    Interrupted,
    Failed,
}
impl Session {
    pub fn start(&mut self, store: &mut Store, prompt: &str) -> Result<()> {
        match self {
            Self::Codex(s) => {
                s.start_turn(store, prompt)?;
            }
            Self::Gemini(s) => {
                s.start_turn(store, prompt)?;
            }
            Self::Claude(s) => {
                s.start_turn(store, prompt)?;
            }
        }
        Ok(())
    }
    pub fn wait(&mut self, store: &mut Store, timeout: Duration) -> Result<Terminal> {
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(
                Instant::now() < deadline,
                "handoff fixture turn deadline reached"
            );
            let wait = Duration::from_millis(100);
            let terminal = match self {
                Self::Codex(s) => match s.next_event(store, wait)? {
                    Some(CodexEvent::Turn { status, .. }) => Some(match status {
                        sitta_core::codex::TurnStatus::Completed => Terminal::Completed,
                        sitta_core::codex::TurnStatus::Interrupted => Terminal::Interrupted,
                        sitta_core::codex::TurnStatus::Failed => Terminal::Failed,
                        sitta_core::codex::TurnStatus::Running => continue,
                    }),
                    _ => None,
                },
                Self::Claude(s) => match s.next_event(store, wait)? {
                    Some(ClaudeEvent::Turn { status, .. }) => Some(match status {
                        sitta_core::claude::TurnStatus::Completed => Terminal::Completed,
                        sitta_core::claude::TurnStatus::Interrupted => Terminal::Interrupted,
                        sitta_core::claude::TurnStatus::Failed => Terminal::Failed,
                        sitta_core::claude::TurnStatus::Running => continue,
                    }),
                    _ => None,
                },
                Self::Gemini(s) => match s.next_event(store, wait)? {
                    Some(GeminiEvent::Turn {
                        needs_continuation: true,
                        ..
                    }) => {
                        s.continue_turn(store)?;
                        None
                    }
                    Some(GeminiEvent::Turn { status, .. }) => Some(match status {
                        sitta_core::gemini::TurnStatus::Completed => Terminal::Completed,
                        sitta_core::gemini::TurnStatus::Interrupted => Terminal::Interrupted,
                        sitta_core::gemini::TurnStatus::Failed => Terminal::Failed,
                        sitta_core::gemini::TurnStatus::Running => continue,
                    }),
                    _ => None,
                },
            };
            if let Some(terminal) = terminal {
                return Ok(terminal);
            }
        }
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        match self {
            Self::Codex(s) => s.interrupt(store, outcome),
            Self::Gemini(s) => s.interrupt(store, outcome),
            Self::Claude(s) => s.interrupt(store, outcome),
        }
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.close(store),
            Self::Gemini(s) => s.close(store),
            Self::Claude(s) => s.close(store),
        }
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.abort(store, Outcome::Failed),
            Self::Gemini(s) => s.abort(store, Outcome::Failed),
            Self::Claude(s) => s.abort(store, Outcome::Failed),
        }
    }
}

pub struct Project {
    pub root: TempDir,
    pub workspace: PathBuf,
    pub db: PathBuf,
    pub store: Store,
    pub task: Task,
}
impl Project {
    pub fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let db = root.path().join("tasks.sqlite");
        let mut store = Store::open(&db)?;
        let task = store.create_task(
            "Complete the same file across provider handoffs",
            &workspace,
        )?;
        Ok(Self {
            root,
            workspace,
            db,
            store,
            task,
        })
    }
    /// Finish fixture construction before any workflow or model runs. Managed
    /// workspaces already belong to this task, so do not create another task.
    pub fn pin_fixture_team(&mut self, team: ExecutionRef) -> Result<()> {
        ensure!(
            self.store.workflow(self.task.id)?.is_none()
                && self.store.report(self.task.id)?.attempts.is_empty(),
            "fixture configuration must precede execution"
        );
        let db = rusqlite::Connection::open(&self.db)?;
        db.execute(
            "UPDATE task_teams SET team_id=?2,revision=?3 WHERE task_id=?1",
            rusqlite::params![self.task.id, team.id, team.revision],
        )?;
        db.execute(
            "UPDATE checkpoints SET data=json_set(data,'$.team',json(?2)) WHERE task_id=?1",
            rusqlite::params![self.task.id, serde_json::to_string(&team)?],
        )?;
        self.task = self.store.task(self.task.id)?;
        Ok(())
    }

    pub fn reopen(&mut self) -> Result<()> {
        // Replace the connection; no provider conversation is restored or replayed.
        self.store = Store::open(&self.db)?;
        Ok(())
    }
    pub fn fixture(&self, provider: Provider) -> Result<Client> {
        let root = self.root.path().join(provider.name());
        fs::create_dir_all(&root)?;
        let executable = root.join("peer");
        if !executable.exists() {
            match provider {
                Provider::Codex | Provider::Claude => {
                    fs::write(
                        &executable,
                        if provider == Provider::Codex {
                            include_str!("codex.py")
                        } else {
                            include_str!("claude.py")
                        },
                    )?;
                    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
                    symlink(&self.db, root.join("tasks.sqlite"))?;
                    if provider == Provider::Codex {
                        codex_runtime::install(&root)?;
                    }
                }
                Provider::Gemini => {
                    let source = root.join("peer.c");
                    fs::write(&source, include_str!("gemini.c"))?;
                    fs::write(
                        root.join("gemini_native.py"),
                        include_str!("gemini_native.py"),
                    )?;
                    let compiled = Command::new("/usr/bin/clang")
                        .args(["-Wall", "-Wextra", "-Werror", "-o"])
                        .arg(&executable)
                        .arg(source)
                        .output()?;
                    ensure!(
                        compiled.status.success(),
                        "compile fixture: {}",
                        String::from_utf8_lossy(&compiled.stderr)
                    );
                }
            }
            fs::write(root.join("mode"), "handoff")?;
        }
        Ok(Client {
            provider,
            executable,
            model: if provider == Provider::Gemini {
                "gemini-fixture"
            } else {
                "fixture-model"
            }
            .into(),
        })
    }
    pub fn mode(&self, provider: Provider, value: &str) -> Result<()> {
        let value = match (provider, value) {
            (Provider::Codex, "limited") => "quota-event",
            (Provider::Codex, "high") => "quota-high",
            (Provider::Codex, "unsafe") => "command",
            _ => value,
        };
        Ok(fs::write(
            self.root.path().join(provider.name()).join("mode"),
            value,
        )?)
    }
    pub fn save_progress(&mut self, attempt: i64, stage: usize) -> Result<Checkpoint> {
        let seq = self.store.attempt(attempt)?.last_seq + 1;
        self.store
            .save_checkpoint(
                attempt,
                seq,
                Progress {
                    completed: vec![format!("stage {stage} independently checked")],
                    remaining: vec!["continue from the saved file and verify independently".into()],
                    constraints: vec!["preserve existing work; use Sitta file tools only".into()],
                },
            )?
            .context("checkpoint was not saved")
    }
}
