use crate::{
    policy::{self, Billing, Bucket, Limits, Usage},
    process::OwnedProcess,
    store::{Event, Store, Task},
};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::os::fd::AsRawFd;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{watch, Mutex, Notify};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    Complete,
    Quota,
    UnknownStop,
    Stale,
    Api,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub prompt: String,
    pub workspace: String,
    pub scenario: Scenario,
    pub fallback: bool,
}
#[derive(Clone, Copy, Debug)]
enum Stop {
    User,
    Exit,
}
struct Engine {
    store: Store,
    leases: HashSet<String>,
    active: HashMap<i64, watch::Sender<Option<Stop>>>,
    closing: bool,
    fixture_usage: HashMap<String, f64>,
}
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Mutex<Engine>>,
    root: PathBuf,
    executable: PathBuf,
    changed: Arc<dyn Fn() + Send + Sync>,
    idle: Arc<Notify>,
    _lock: Arc<std::fs::File>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn limits() -> Limits {
    Limits {
        max_percent: 80.0,
        max_age_ms: 30_000,
        api_allowed: false,
        api_remaining_micros: 0,
    }
}
fn usage(provider: &str, percent: f64) -> Usage {
    Usage {
        bucket: Bucket {
            account: "fixture-account".into(),
            product: "fixture".into(),
            name: provider.into(),
        },
        used_percent: percent,
        observed_ms: now(),
        resets_ms: now() + 600_000,
    }
}
impl Runtime {
    pub fn open(
        root: PathBuf,
        executable: PathBuf,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        std::fs::create_dir_all(&root)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("runtime.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("Sitta가 이미 이 작업 저장소를 사용 중입니다.");
        }
        let mut store = Store::open(&root.join("sitta.sqlite"))?;
        let leases = store.recover()?.into_iter().collect();
        Ok(Self {
            inner: Arc::new(Mutex::new(Engine {
                store,
                leases,
                active: HashMap::new(),
                closing: false,
                fixture_usage: HashMap::new(),
            })),
            root,
            executable,
            changed: Arc::new(changed),
            idle: Arc::new(Notify::new()),
            _lock: Arc::new(lock),
        })
    }
    pub async fn tasks(&self) -> Result<Vec<Task>> {
        self.inner.lock().await.store.tasks()
    }
    pub async fn events(&self, id: i64) -> Result<Vec<Event>> {
        self.inner.lock().await.store.events(id)
    }
    pub async fn submit(&self, req: Request) -> Result<i64> {
        if req.prompt.trim().is_empty() || req.prompt.len() > 4000 {
            bail!("작업 이름을 1~4,000바이트로 입력해 주세요.");
        }
        if req.workspace.is_empty()
            || req.workspace.len() > 40
            || !req
                .workspace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            bail!("작업 공간 이름은 영문·숫자·하이픈·밑줄로 입력해 주세요.");
        }
        let mut e = self.inner.lock().await;
        if e.closing {
            bail!("앱이 종료 중입니다.");
        }
        if e.leases.contains(&req.workspace) {
            bail!("이 작업 공간은 사용 중이거나 이전 실행의 종료 확인이 필요합니다.");
        }
        if e.active.len() >= 2 {
            bail!("동시에 실행할 수 있는 모의 작업은 2개입니다.");
        }
        let id = e.store.create(req.prompt.trim(), &req.workspace)?;
        let (cancel, rx) = watch::channel(None);
        e.leases.insert(req.workspace.clone());
        e.active.insert(id, cancel);
        drop(e);
        (self.changed)();
        let runtime = self.clone();
        tokio::spawn(async move {
            let result = runtime.execute(id, &req, rx).await;
            let mut e = runtime.inner.lock().await;
            if let Err(error) = result {
                // Storage/protocol failures never grant the next writer ownership.
                let _ = e.store.transition(
                    id,
                    "paused",
                    &format!("실행을 확인하지 못했습니다: {error}"),
                    true,
                );
            }
            let safe = e.store.is_safe(id).unwrap_or(false);
            if safe {
                e.leases.remove(&req.workspace);
            }
            e.active.remove(&id);
            drop(e);
            (runtime.changed)();
            runtime.idle.notify_waiters();
        });
        Ok(id)
    }
    pub async fn cancel(&self, id: i64) -> Result<()> {
        let e = self.inner.lock().await;
        let cancel = e.active.get(&id).context("실행 중인 작업이 아닙니다.")?;
        cancel
            .send(Some(Stop::User))
            .map_err(|_| anyhow::anyhow!("작업이 이미 종료됐습니다."))?;
        Ok(())
    }
    pub async fn reset_fixture_usage(&self) -> Result<()> {
        let mut engine = self.inner.lock().await;
        if engine.closing || !engine.active.is_empty() {
            bail!("모의 작업이 모두 끝난 뒤 한도를 초기화해 주세요.");
        }
        engine.fixture_usage.clear();
        Ok(())
    }
    pub async fn shutdown(&self) -> Result<()> {
        {
            let mut e = self.inner.lock().await;
            e.closing = true;
            for cancel in e.active.values() {
                let _ = cancel.send(Some(Stop::Exit));
            }
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.idle.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.inner.lock().await.active.is_empty() {
                    break;
                }
                notified.await;
            }
        })
        .await
        .context("실행기 종료 확인 시간이 초과됐습니다.")?;
        Ok(())
    }
    async fn transition(
        &self,
        id: i64,
        state: &str,
        reason: &str,
        unsafe_owner: bool,
    ) -> Result<()> {
        self.inner
            .lock()
            .await
            .store
            .transition(id, state, reason, unsafe_owner)?;
        (self.changed)();
        Ok(())
    }
    async fn execute(
        &self,
        id: i64,
        req: &Request,
        mut cancel: watch::Receiver<Option<Stop>>,
    ) -> Result<()> {
        for attempt in 0..=1 {
            if cancel.borrow().is_some() {
                self.transition(id, "interrupted", "작업을 중단했습니다.", false)
                    .await?;
                return Ok(());
            }
            let provider = if attempt == 0 {
                "모의 기본"
            } else {
                "모의 폴백"
            };
            // A fixture query is immediate; the bucket value is shared by all tasks.
            let mut engine = self.inner.lock().await;
            let mut snapshot = usage(
                provider,
                *engine.fixture_usage.get(provider).unwrap_or(&10.0),
            );
            if req.scenario == Scenario::Stale && attempt == 0 {
                snapshot.observed_ms = 0;
            }
            let billing = if req.scenario == Scenario::Api {
                Billing::Api { reserved_micros: 1 }
            } else {
                Billing::Subscription
            };
            if let Err(reason) =
                policy::authorize(&snapshot.bucket, Some(&snapshot), &limits(), billing, now())
            {
                drop(engine);
                // No real billing path is implemented. API attempts are always blocked.
                if req.fallback && attempt == 0 && req.scenario != Scenario::Api {
                    self.inner.lock().await.store.notice(
                        id,
                        "fallback",
                        &format!("{reason} 모의 기본 → 모의 폴백. 추가 API 비용 없음."),
                    )?;
                    (self.changed)();
                    continue;
                }
                self.transition(id, "paused", reason, false).await?;
                return Ok(());
            }
            let run = engine.store.begin(id, provider)?;
            drop(engine);
            (self.changed)();
            let cwd = self
                .root
                .join("workspaces")
                .join(&req.workspace)
                .join(format!("run-{run}"));
            std::fs::create_dir_all(&cwd)?;
            let mode = if attempt > 0 {
                "complete"
            } else {
                match req.scenario {
                    Scenario::Quota => "quota",
                    Scenario::UnknownStop => "unknown_stop",
                    _ => "complete",
                }
            };
            let mut process = OwnedProcess::spawn(&self.executable, &cwd, mode)?;
            let deadline = tokio::time::sleep(Duration::from_secs(8));
            tokio::pin!(deadline);
            let outcome: Result<&str> = loop {
                if cancel.borrow().is_some() {
                    break Ok("cancelled");
                }
                tokio::select! {
                    biased;
                    _ = cancel.changed() => { break Ok("cancelled"); }
                    _ = &mut deadline => { break Ok("timeout"); }
                    frame = process.next() => {
                        match frame {
                            Err(error) => break Err(error),
                            Ok(None) => break Ok("incomplete"),
                            Ok(Some(frame)) => {
                                let mut engine = self.inner.lock().await;
                                let accepted = match engine.store.event(id,run,frame.seq,&format!("진행 {}/20",frame.seq)) {
                                    Ok(value)=>value,Err(error)=>break Err(error),
                                };
                                if !accepted { continue; }
                                let shared = engine.fixture_usage.entry(provider.to_owned()).or_insert(10.0);
                                // Fixture quota only rises until explicitly reset; a later event must not erase another task's limit.
                                *shared = shared.max(frame.used_percent);
                                snapshot.used_percent = *shared;
                                drop(engine);
                                (self.changed)();
                                snapshot.observed_ms=now();
                                if policy::authorize(&snapshot.bucket,Some(&snapshot),&limits(),billing,now()).is_err() { break Ok("quota"); }
                                if frame.complete { break Ok("complete"); }
                            }
                        }
                    }
                }
            };
            // Cleanup happens even on malformed output or a failed state write.
            let stopping = self
                .transition(
                    id,
                    "stopping",
                    "실행기와 배경 작업의 종료를 확인하고 있습니다.",
                    true,
                )
                .await;
            let gone = process.stop().await?;
            stopping?;
            let outcome = outcome?;
            if !gone || (req.scenario == Scenario::UnknownStop && attempt == 0) {
                self.transition(
                    id,
                    "paused",
                    "종료 근거가 불충분해 폴백과 추가 쓰기를 막았습니다.",
                    true,
                )
                .await?;
                return Ok(());
            }
            if cancel.borrow().is_some() || outcome == "cancelled" {
                self.transition(
                    id,
                    "interrupted",
                    "실행기와 배경 작업을 종료했습니다.",
                    false,
                )
                .await?;
                return Ok(());
            }
            if outcome == "quota" {
                if req.fallback && attempt == 0 {
                    // Persist notification before changing provider. The old writer is already gone.
                    self.inner.lock().await.store.notice(
                        id,
                        "fallback",
                        "사용량 80% 도달: 모의 기본 → 모의 폴백. 추가 API 비용 없음.",
                    )?;
                    (self.changed)();
                    continue;
                }
                self.transition(
                    id,
                    "paused",
                    "사용량 한도에 도달했습니다. 실행할 폴백이 없습니다.",
                    false,
                )
                .await?;
                return Ok(());
            }
            if outcome == "complete"
                && std::fs::read_to_string(cwd.join("result.txt"))
                    .ok()
                    .as_deref()
                    == Some("fixture-complete\n")
            {
                self.transition(
                    id,
                    "completed",
                    "모의 산출물과 실행기 종료를 확인했습니다.",
                    false,
                )
                .await?;
            } else {
                self.transition(
                    id,
                    "failed",
                    "모의 작업 결과를 확인하지 못했거나 실행 시간이 초과됐습니다.",
                    false,
                )
                .await?;
            }
            return Ok(());
        }
        Ok(())
    }
}
