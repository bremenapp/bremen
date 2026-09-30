use crate::{
    policy::{self, Billing, Bucket, Limits, QuotaRule, Usage},
    process::OwnedProcess,
    store::{Event, RunReport, Store, Task},
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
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
    QuotaFiveHour,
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
    fixture_usage: HashMap<String, Vec<Usage>>,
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
// Fixture bounds keep local tests finite; these are not product task settings.
const FIXTURE_RUN_TIMEOUT: Duration = Duration::from_secs(8);
const FIXTURE_CONCURRENCY: usize = 2;
const FIXTURE_PROVIDERS: [&str; 2] = ["모의 기본", "모의 폴백"];
const FIXTURE_WINDOWS: [(&str, u64, f64); 2] = [
    ("5h", 5 * 60 * 60 * 1000, 90.0),
    ("weekly", 7 * 24 * 60 * 60 * 1000, 80.0),
];
#[derive(Serialize)]
pub struct UsageView {
    pub provider: String,
    pub window: String,
    pub used_percent: f64,
    pub max_percent: f64,
    pub observed_ms: u64,
    pub resets_ms: u64,
}
fn rules(provider: &str) -> Vec<QuotaRule> {
    FIXTURE_WINDOWS
        .iter()
        .map(|(name, _, cap)| QuotaRule {
            bucket: Bucket {
                account: "fixture-account".into(),
                product: provider.into(),
                name: (*name).into(),
            },
            limits: Limits {
                max_percent: *cap,
                max_age_ms: 30_000,
                api_allowed: false,
                api_remaining_micros: 0,
            },
        })
        .collect()
}
fn initial_usage(provider: &str, at: u64) -> Vec<Usage> {
    rules(provider)
        .into_iter()
        .zip(FIXTURE_WINDOWS)
        .map(|(rule, (_, duration, _))| Usage {
            bucket: rule.bucket,
            used_percent: 10.0,
            observed_ms: at,
            resets_ms: at + duration,
        })
        .collect()
}
fn initial_fixture_usage() -> HashMap<String, Vec<Usage>> {
    let at = now();
    FIXTURE_PROVIDERS
        .into_iter()
        .map(|provider| (provider.into(), initial_usage(provider, at)))
        .collect()
}
// The local fixture can answer immediately. Real adapters must obtain a new
// provider observation after reset; elapsed time alone never establishes 0% use.
fn refresh_fixture_usage(snapshots: &mut [Usage], at: u64) {
    for (snapshot, (_, duration, _)) in snapshots.iter_mut().zip(FIXTURE_WINDOWS) {
        if at >= snapshot.resets_ms {
            snapshot.used_percent = 10.0;
            snapshot.resets_ms = at + duration;
        }
        snapshot.observed_ms = at;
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
                fixture_usage: initial_fixture_usage(),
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
    pub async fn report(&self, id: i64) -> Result<Vec<RunReport>> {
        self.inner.lock().await.store.report(id)
    }
    pub async fn usage(&self) -> Vec<UsageView> {
        let engine = self.inner.lock().await;
        FIXTURE_PROVIDERS
            .iter()
            .flat_map(|provider| {
                engine.fixture_usage[*provider]
                    .iter()
                    .zip(FIXTURE_WINDOWS)
                    .map(|(snapshot, (_, _, cap))| UsageView {
                        provider: (*provider).into(),
                        window: snapshot.bucket.name.clone(),
                        used_percent: snapshot.used_percent,
                        max_percent: cap,
                        observed_ms: snapshot.observed_ms,
                        resets_ms: snapshot.resets_ms,
                    })
            })
            .collect()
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
        if e.active.len() >= FIXTURE_CONCURRENCY {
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
        engine.fixture_usage = initial_fixture_usage();
        drop(engine);
        (self.changed)();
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
        let mut fallback_reason = None;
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
            let mut engine = self.inner.lock().await;
            let snapshots = engine
                .fixture_usage
                .get_mut(provider)
                .context("모의 사용량이 없습니다.")?;
            refresh_fixture_usage(snapshots, now());
            if req.scenario == Scenario::Stale && attempt == 0 {
                snapshots[0].observed_ms = 0;
            }
            let quota_rules = rules(provider);
            let billing = if req.scenario == Scenario::Api {
                Billing::Api { reserved_micros: 1 }
            } else {
                Billing::Subscription
            };
            if let Err(reason) = policy::authorize_all(&quota_rules, snapshots, billing, now()) {
                drop(engine);
                // No real billing path is implemented. API attempts are always blocked.
                if req.fallback && attempt == 0 && req.scenario != Scenario::Api {
                    self.inner.lock().await.store.notice(
                        id,
                        "fallback",
                        &format!("{reason} 모의 기본 → 모의 폴백. 추가 API 비용 없음."),
                    )?;
                    fallback_reason = Some(reason);
                    (self.changed)();
                    continue;
                }
                self.transition(id, "paused", &reason, false).await?;
                return Ok(());
            }
            let run = engine.store.begin_fixture(
                id,
                provider,
                now(),
                fallback_reason
                    .as_deref()
                    .map(|reason| (FIXTURE_PROVIDERS[0], reason)),
            )?;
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
                    Scenario::QuotaFiveHour => "quota_five_hour",
                    Scenario::UnknownStop => "unknown_stop",
                    _ => "complete",
                }
            };
            let mut process = OwnedProcess::spawn(&self.executable, &cwd, mode)?;
            let deadline = tokio::time::sleep(FIXTURE_RUN_TIMEOUT);
            tokio::pin!(deadline);
            let mut quota_reason = String::new();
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
                                let values = [frame.five_hour_percent, frame.weekly_percent];
                                if values.iter().any(|v| !v.is_finite() || !(0.0..=100.0).contains(v)) {
                                    break Err(anyhow::anyhow!("모의 사용량 값이 올바르지 않습니다."));
                                }
                                let shared = engine.fixture_usage.get_mut(provider).context("모의 사용량이 없습니다.")?;
                                let at = now();
                                refresh_fixture_usage(shared, at);
                                // Each fixture window rises independently until its own reset.
                                for (snapshot, value) in shared.iter_mut().zip(values) {
                                    snapshot.used_percent = snapshot.used_percent.max(value);
                                }
                                let admission = policy::authorize_all(&quota_rules, shared, billing, at);
                                drop(engine);
                                (self.changed)();
                                if let Err(reason) = admission {
                                    quota_reason = reason;
                                    break Ok("quota");
                                }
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
                        &format!("{quota_reason} 모의 기본 → 모의 폴백. 추가 API 비용 없음."),
                    )?;
                    fallback_reason = Some(quota_reason);
                    (self.changed)();
                    continue;
                }
                self.transition(
                    id,
                    "paused",
                    &format!("{quota_reason} 실행할 폴백이 없습니다."),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_reset_only_refreshes_the_elapsed_window() {
        let at = 100;
        let mut values = initial_usage("모의 기본", at);
        values[0].used_percent = 90.0;
        values[1].used_percent = 80.0;
        let weekly_reset = values[1].resets_ms;
        let short_reset = values[0].resets_ms;
        refresh_fixture_usage(&mut values, short_reset);
        assert_eq!(values[0].used_percent, 10.0);
        assert_eq!(values[1].used_percent, 80.0);
        assert_eq!(values[1].resets_ms, weekly_reset);
        assert!(policy::authorize_all(
            &rules("모의 기본"),
            &values,
            Billing::Subscription,
            short_reset
        )
        .unwrap_err()
        .starts_with("weekly:"));
        refresh_fixture_usage(&mut values, weekly_reset);
        assert!(policy::authorize_all(
            &rules("모의 기본"),
            &values,
            Billing::Subscription,
            weekly_reset
        )
        .is_ok());
    }
}
