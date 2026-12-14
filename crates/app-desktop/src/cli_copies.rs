//! Bremen's own copy of each provider CLI, in `<app data>/clis/<cli>/<version>`.
//! Tasks run only these copies, never the user's own `claude` or `codex`.
//!
//! Connect installs the tested copy on demand. Every six hours
//! Bremen looks for a newer release, downloads it next to the current copy,
//! and runs the same model-free connection check a new account gets. A
//! release that passes is ready; the host switches to it when no task runs
//! that CLI (always, or only on Update when automatic updates are off). A
//! release that fails the check stays unused, and `state.json` remembers it so a
//! restart does not download it again. A failed download keeps the current
//! copy and tries again later, waiting longer each time. Each provider runs at most one download or
//! check at a time. Keep one prior copy across launches to recover
//! from a missing or incompatible replacement without a download.
use crate::cli_release::{self, Release, Sources};
use anyhow::{Context, Result};
use app_core::providers::{Client, CompatibilityError, Provider};
use app_core::{ModelCapabilities, Store};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Product decision: look for a newer release every six hours.
const CHECK_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
/// Product decision: after a failed download wait 1, 5, 15, 60 and 180
/// minutes, then six hours between tries.
const RETRY_MINUTES: [u64; 6] = [1, 5, 15, 60, 180, 360];

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The version a fresh copy starts at: the newest one Bremen was tested with.
pub(crate) fn tested_version(provider: Provider) -> &'static str {
    provider
        .tested_versions()
        .last()
        .expect("Every provider has a tested CLI version")
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Installing {
    pub version: String,
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Failure {
    pub version: Option<String>,
    pub message: String,
    /// When Bremen tries again on its own; none after Cancel.
    pub retry_at_ms: Option<u64>,
}

/// A model only a newer release offers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct NewModel {
    pub model: app_core::ModelId,
}

/// What Home shows about one provider's copy.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct CopyStatus {
    /// The version tasks run now.
    pub version: Option<String>,
    pub installing: Option<Installing>,
    /// A newer release that passed Bremen's check and waits to replace the copy.
    pub ready: Option<String>,
    /// A newer release that did not pass Bremen's check.
    pub unverified: Option<String>,
    pub failure: Option<Failure>,
    /// Models that only `ready` or `unverified` offers.
    pub new_models: Vec<NewModel>,
    /// Update was pressed; the copy switches once no task runs this CLI.
    pub requested: bool,
}

#[derive(Default)]
struct Entry {
    previous: Option<String>,
    rollback: bool,
    maintenance: bool,
    status: CopyStatus,
    failures: u32,
    next_check_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    current: BTreeMap<String, String>,
    #[serde(default)]
    previous: BTreeMap<String, String>,
    /// The newest release that failed the check, kept so a restart does not
    /// download it again.
    #[serde(default)]
    unverified: BTreeMap<String, Unverified>,
}

#[derive(Serialize, Deserialize)]
struct Unverified {
    version: String,
    new_models: Vec<NewModel>,
}

/// What a check of a downloaded release needs: an account the CLI is signed
/// in to, and where a connection check keeps its files.
#[derive(Clone)]
pub(crate) struct Verifier {
    pub client: Client,
    pub database: PathBuf,
    pub workspace: PathBuf,
    pub catalog: Vec<ModelCapabilities>,
    pub policy: Option<app_core::MetadataPolicy>,
}

enum Want {
    /// The tested version, for a provider with no copy yet.
    First(Provider),
    /// The newest release, checked with this account.
    Newer(Provider, Box<Verifier>),
}
impl Want {
    fn provider(&self) -> Provider {
        match self {
            Self::First(p) | Self::Newer(p, _) => *p,
        }
    }
}

enum Outcome {
    Installed {
        version: String,
    },
    UpToDate,
    Ready {
        version: String,
        new_models: Vec<NewModel>,
    },
    Unverified {
        version: String,
        new_models: Vec<NewModel>,
    },
}

struct Job {
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    result: mpsc::Receiver<Result<Outcome>>,
}

/// A copy the host switched to.
pub(crate) struct Switched {
    pub provider: Provider,
    pub from: Option<String>,
    pub to: String,
}

pub(crate) struct CliCopies {
    root: PathBuf,
    sources: Sources,
    entries: Arc<Mutex<BTreeMap<Provider, Entry>>>,
    jobs: BTreeMap<Provider, Job>,
}

impl CliCopies {
    pub fn open(directory: &Path, sources: Sources) -> Self {
        let root = directory.join("clis");
        let saved: Saved = fs::read(root.join("state.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut entries = BTreeMap::new();
        for provider in Provider::ALL {
            let folder = root.join(cli_release::key(provider));
            // A download or unpack the last run left unfinished is not a copy.
            for leftover in fs::read_dir(&folder).into_iter().flatten().flatten() {
                let name = leftover.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(".download-") || name.starts_with(".staging-") {
                    let _ = fs::remove_dir_all(leftover.path());
                    let _ = fs::remove_file(leftover.path());
                }
            }
            let key = cli_release::key(provider);
            let version = saved
                .current
                .get(key)
                .into_iter()
                .chain(saved.previous.get(key))
                .find(|v| {
                    cli_release::newer(v, "0")
                        && cli_release::executable(provider, &folder.join(v)).is_file()
                })
                .cloned();
            let unverified = saved
                .unverified
                .get(cli_release::key(provider))
                .filter(|u| cli_release::newer(&u.version, version.as_deref().unwrap_or("0")));
            let previous = saved
                .previous
                .get(key)
                .filter(|older| {
                    version
                        .as_ref()
                        .is_some_and(|v| cli_release::newer(v, older))
                        && cli_release::executable(provider, &folder.join(older)).is_file()
                })
                .cloned();
            entries.insert(
                provider,
                Entry {
                    previous,
                    maintenance: version.is_some(),
                    status: CopyStatus {
                        version,
                        unverified: unverified.map(|u| u.version.clone()),
                        new_models: unverified.map(|u| u.new_models.clone()).unwrap_or_default(),
                        ..CopyStatus::default()
                    },
                    ..Entry::default()
                },
            );
        }
        Self {
            root,
            sources,
            entries: Arc::new(Mutex::new(entries)),
            jobs: BTreeMap::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Provider, Entry>> {
        self.entries
            .lock()
            .expect("Copy state must not be used after a panicking update")
    }

    pub fn status(&self, provider: Provider) -> CopyStatus {
        let mut status = self.lock()[&provider].status.clone();
        // Include the release lookup before the first download progress event.
        if status.version.is_none() && status.installing.is_none() && self.busy(provider) {
            status.installing = Some(Installing {
                version: tested_version(provider).into(),
                received: 0,
                total: None,
            });
        }
        status
    }

    /// The runnable file tasks use for `provider`, once a copy is installed.
    pub fn executable(&self, provider: Provider) -> Option<PathBuf> {
        let version = self.lock().get(&provider)?.status.version.clone()?;
        Some(self.path(provider, &version))
    }

    fn folder(&self, provider: Provider) -> PathBuf {
        self.root.join(cli_release::key(provider))
    }
    fn path(&self, provider: Provider, version: &str) -> PathBuf {
        cli_release::executable(provider, &self.folder(provider).join(version))
    }

    pub fn busy(&self, provider: Provider) -> bool {
        self.jobs.contains_key(&provider)
    }

    /// Avoid cloning the account and model catalog until a check is due.
    pub fn due(&self, provider: Provider) -> bool {
        if self.busy(provider) {
            return false;
        }
        let entries = self.lock();
        let entry = &entries[&provider];
        let now = now_ms();
        !entry.rollback
            && entry.next_check_ms <= now
            && entry.status.ready.is_none()
            && entry
                .status
                .failure
                .as_ref()
                .is_none_or(|f| f.retry_at_ms.is_some_and(|at| at <= now))
    }

    /// Only a saved subscription or an explicit Connect needs a copy.
    pub fn schedule(&mut self, provider: Provider, verifier: Option<Verifier>) {
        if !self.due(provider) {
            return;
        }
        let installed = {
            let entries = self.lock();
            let status = &entries[&provider].status;
            status.version.as_deref().is_some_and(|version| {
                status.unverified.as_deref() == Some(tested_version(provider))
                    || !cli_release::newer(tested_version(provider), version)
            })
        };
        if !installed {
            self.start(Want::First(provider));
        } else if let Some(verifier) = verifier {
            self.start(Want::Newer(provider, Box::new(verifier)));
        }
    }

    /// Stop the provider's download and delete what it received. Bremen does
    /// not try again until Try again.
    pub fn cancel(&mut self, provider: Provider) {
        if let Some(job) = self.jobs.get(&provider) {
            job.cancel.store(true, Ordering::Release);
        }
    }

    /// Clear a failure and try now.
    pub fn retry(&mut self, provider: Provider, verifier: Option<Verifier>) {
        {
            let mut entries = self.lock();
            let entry = entries
                .get_mut(&provider)
                .expect("Every provider has an entry");
            entry.status.failure = None;
            entry.next_check_ms = 0;
        }
        self.schedule(provider, verifier);
        crate::bridge::changed();
    }

    /// Mark the ready release to switch to once no task runs this CLI.
    pub fn request(&mut self, provider: Provider) {
        if let Some(entry) = self.lock().get_mut(&provider) {
            entry.status.requested = entry.status.ready.is_some();
        }
    }

    /// Check live tasks only when a copy actually needs to change or be pruned.
    pub fn needs_maintenance(&self, provider: Provider, automatic: bool) -> bool {
        if self.busy(provider) {
            return false;
        }
        let entries = self.lock();
        let entry = &entries[&provider];
        entry.maintenance
            || entry.rollback
            || (entry.status.ready.is_some() && (automatic || entry.status.requested))
    }

    /// Collect completed downloads and checks on the host thread.
    pub fn poll(&mut self) {
        for provider in Provider::ALL {
            let Some(job) = self.jobs.get(&provider) else {
                continue;
            };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("The CLI download stopped"))
                }
            };
            let job = self
                .jobs
                .remove(&provider)
                .expect("The finished job is still registered");
            let _ = job.worker.join();
            let cancelled = job.cancel.load(Ordering::Acquire);
            let mut changed_current = None;
            let mut changed_unverified = None;
            {
                let mut entries = self.lock();
                let entry = entries
                    .get_mut(&provider)
                    .expect("Every provider has an entry");
                entry.maintenance = true;
                let attempted = entry.status.installing.take().map(|i| i.version);
                let now = now_ms();
                match result {
                    Ok(outcome) => {
                        entry.failures = 0;
                        entry.status.failure = None;
                        entry.next_check_ms = now + CHECK_INTERVAL_MS;
                        match outcome {
                            Outcome::Installed { version } => {
                                // The pinned copy may already be old: look for a
                                // newer one as soon as an account can check it.
                                entry.next_check_ms = now;
                                entry.status.version = Some(version.clone());
                                changed_current = Some(version);
                            }
                            Outcome::UpToDate => {}
                            Outcome::Ready {
                                version,
                                new_models,
                            } => {
                                entry.status.ready = Some(version);
                                if entry.status.unverified.take().is_some() {
                                    changed_unverified = Some(None);
                                }
                                entry.status.new_models = new_models;
                            }
                            Outcome::Unverified {
                                version,
                                new_models,
                            } => {
                                entry.status.unverified = Some(version.clone());
                                entry.status.new_models = new_models.clone();
                                changed_unverified = Some(Some(Unverified {
                                    version,
                                    new_models,
                                }));
                            }
                        }
                    }
                    Err(error) => {
                        app_core::diagnostic!("cli copy", "{provider:?}: {error:#}");
                        entry.failures += 1;
                        let wait = RETRY_MINUTES
                            [(entry.failures as usize - 1).min(RETRY_MINUTES.len() - 1)];
                        entry.status.failure = Some(Failure {
                            version: attempted,
                            message: if cancelled {
                                "Cancelled".into()
                            } else {
                                format!("{error:#}")
                            },
                            retry_at_ms: (!cancelled).then_some(now + wait * 60_000),
                        });
                    }
                }
            }
            if let Some(version) = changed_current {
                if let Err(error) = self.save(provider, &version, None, None) {
                    app_core::diagnostic!("cli copy", "could not save the copy version: {error:#}");
                }
            }
            if let Some(unverified) = changed_unverified {
                let key = cli_release::key(provider);
                let saved = self.change_saved(|saved| match unverified {
                    Some(u) => {
                        saved.unverified.insert(key.into(), u);
                    }
                    None => {
                        saved.unverified.remove(key);
                    }
                });
                if let Err(error) = saved {
                    app_core::diagnostic!("cli copy", "could not save the failed check: {error:#}");
                }
            }
            crate::bridge::changed();
        }
    }

    /// Ignore late results for an executable the host has already replaced.
    pub fn reject_current(&mut self, provider: Provider, executable: &Path) {
        if self.executable(provider).as_deref() != Some(executable) {
            return;
        }
        if let Some(entry) = self.lock().get_mut(&provider) {
            entry.rollback = entry.previous.is_some();
        }
    }

    /// A rejected update goes back to the previous copy as soon as it is idle.
    /// Forward updates also require automatic updates or an explicit request.
    pub fn switch_if_ready(
        &mut self,
        provider: Provider,
        automatic: bool,
        idle: bool,
    ) -> Option<Switched> {
        if !idle || self.busy(provider) {
            return None;
        }
        let (from, to, rollback) = {
            let entries = self.lock();
            let entry = &entries[&provider];
            let status = &entry.status;
            let to = if entry.rollback {
                entry.previous.clone()?
            } else if automatic || status.requested {
                status.ready.clone()?
            } else {
                return None;
            };
            (status.version.clone(), to, entry.rollback)
        };
        let executable = self.path(provider, &to);
        if !executable.is_file() {
            let mut entries = self.lock();
            let entry = entries.get_mut(&provider)?;
            if rollback {
                entry.previous = None;
                entry.rollback = false;
                return None;
            }
            let status = &mut entry.status;
            status.ready = None;
            status.requested = false;
            return None;
        }
        let previous = if rollback { None } else { from.clone() };
        let rejected = from.clone().filter(|_| rollback);
        if let Err(error) = self.save(provider, &to, previous.as_deref(), rejected.as_deref()) {
            app_core::diagnostic!("cli copy", "could not save the copy version: {error:#}");
            return None;
        }
        {
            let mut entries = self.lock();
            let entry = entries.get_mut(&provider)?;
            entry.maintenance = true;
            entry.previous = previous;
            entry.rollback = false;
            if rollback {
                entry.status.unverified = rejected;
                entry.status.failure = None;
                entry.next_check_ms = 0;
            }
            let status = &mut entry.status;
            status.version = Some(to.clone());
            status.ready = None;
            status.requested = false;
            status.new_models.clear();
        }
        crate::bridge::changed();
        Some(Switched { provider, from, to })
    }

    /// Keep only the current and staged copies and one fallback.
    /// The host calls this only while no task runs the CLI.
    pub fn prune_unused(&self, provider: Provider) {
        if self.busy(provider) {
            return;
        }
        let (current, ready, previous) = {
            let mut entries = self.lock();
            let entry = entries
                .get_mut(&provider)
                .expect("Every provider has an entry");
            entry.maintenance = false;
            (
                entry.status.version.clone(),
                entry.status.ready.clone(),
                entry.previous.clone(),
            )
        };
        let Some(current) = current else { return };
        for entry in fs::read_dir(self.folder(provider))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name();
            let keep = name == current.as_str()
                || previous.as_deref().is_some_and(|v| name == v)
                || ready.as_deref().is_some_and(|r| name == r)
                || name.to_string_lossy().starts_with('.');
            if !keep && entry.path().is_dir() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn save(
        &self,
        provider: Provider,
        version: &str,
        previous: Option<&str>,
        rejected: Option<&str>,
    ) -> Result<()> {
        self.change_saved(|saved| {
            let key = cli_release::key(provider);
            saved.current.insert(key.into(), version.into());
            saved.previous.remove(key);
            if let Some(version) = rejected {
                saved.unverified.insert(
                    key.into(),
                    Unverified {
                        version: version.into(),
                        new_models: vec![],
                    },
                );
            }
            if let Some(previous) = previous {
                saved.previous.insert(key.into(), previous.into());
            }
        })
    }

    fn change_saved(&self, change: impl FnOnce(&mut Saved)) -> Result<()> {
        let path = self.root.join("state.json");
        let mut saved: Saved = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        change(&mut saved);
        fs::create_dir_all(&self.root)?;
        app_core::durable_file::replace(&path, &serde_json::to_vec_pretty(&saved)?)
    }

    fn start(&mut self, want: Want) {
        let provider = want.provider();
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, result) = mpsc::channel();
        let folder = self.folder(provider);
        let sources = self.sources.clone();
        let entries = self.entries.clone();
        let current = self.lock()[&provider].status.version.clone();
        let stop = cancel.clone();
        let worker = thread::spawn(move || {
            #[expect(
                clippy::disallowed_methods,
                reason = "The copy worker must return its failure to the host."
            )]
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(want, current, &folder, &sources, &entries, &stop)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("The CLI download stopped")));
            let _ = sender.send(outcome);
            crate::bridge::changed();
        });
        self.jobs.insert(
            provider,
            Job {
                cancel,
                worker,
                result,
            },
        );
    }

    pub fn stop(&mut self) {
        for job in self.jobs.values() {
            job.cancel.store(true, Ordering::Release);
        }
        for job in std::mem::take(&mut self.jobs).into_values() {
            let _ = job.worker.join();
        }
    }
}

impl Drop for CliCopies {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(
    want: Want,
    current: Option<String>,
    folder: &Path,
    sources: &Sources,
    entries: &Mutex<BTreeMap<Provider, Entry>>,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    let provider = want.provider();
    let release = match &want {
        Want::First(_) => Release::of(provider, tested_version(provider), sources, cancel)?,
        Want::Newer(..) => {
            let latest = Release::latest(provider, sources, cancel)?;
            let current = current.as_deref().unwrap_or("0");
            let known = {
                let entries = entries
                    .lock()
                    .expect("Copy state must not be used after a panicking update");
                let status = &entries[&provider].status;
                [&status.ready, &status.unverified]
                    .iter()
                    .any(|v| v.as_deref() == Some(latest.version.as_str()))
            };
            if !cli_release::newer(&latest.version, current) || known {
                return Ok(Outcome::UpToDate);
            }
            // The offline permissions fixture found no request_permissions
            // tool in this release's code mode. Discovery alone misses that.
            if provider == Provider::Codex && latest.version == "0.177.1" {
                return Ok(Outcome::Unverified {
                    version: latest.version,
                    new_models: Vec::new(),
                });
            }
            latest
        }
    };
    let destination = folder.join(&release.version);
    let executable = cli_release::executable(provider, &destination);
    if !executable.is_file() {
        fs::create_dir_all(folder)?;
        let total = release.size(sources, cancel);
        let progress = |received| {
            if let Some(entry) = entries
                .lock()
                .expect("Copy state must not be used after a panicking update")
                .get_mut(&provider)
            {
                entry.status.installing = Some(Installing {
                    version: release.version.clone(),
                    received,
                    total,
                });
            }
            crate::bridge::changed();
        };
        let mut progress = progress;
        progress(0);
        let file = folder.join(format!(".download-{}", release.version));
        let result = release
            .download(&file, sources, cancel, &mut progress)
            .and_then(|()| release.install(&file, &destination, cancel));
        let _ = fs::remove_file(&file);
        result?;
    }
    let reported = installed_version(provider, &executable)?;
    anyhow::ensure!(
        reported == release.version,
        "The downloaded {} says it is {reported}, not {}",
        provider.properties().cli_name,
        release.version
    );
    match want {
        Want::First(_) if current.is_some() => Ok(Outcome::Ready {
            version: release.version,
            new_models: Vec::new(),
        }),
        Want::First(_) => Ok(Outcome::Installed {
            version: release.version,
        }),
        Want::Newer(_, verifier) => {
            let mut client = verifier.client.clone();
            client.executable = executable;
            let mut store = Store::open(&verifier.database)?;
            if let Some(policy) = &verifier.policy {
                store.set_metadata_policy(policy.clone());
            }
            fs::create_dir_all(&verifier.workspace)?;
            // A release whose catalog arrives but whose check fails still
            // names the models it would add, so the menu can say why they wait.
            let mut listed = Vec::new();
            let checked = client
                .discover(&mut store, &verifier.workspace)
                .and_then(|discovery| {
                    listed = new_models(&verifier.catalog, &discovery.capabilities());
                    client.clone().accept_discovery(&discovery)
                });
            match checked {
                Ok(()) => Ok(Outcome::Ready {
                    new_models: listed,
                    version: release.version,
                }),
                Err(error) if error.downcast_ref::<CompatibilityError>().is_some() => {
                    app_core::diagnostic!(
                        "cli copy",
                        "{provider:?} {} failed the check: {error:#}",
                        release.version
                    );
                    // Nothing runs an unverified release; free its disk space.
                    let _ = fs::remove_dir_all(&destination);
                    Ok(Outcome::Unverified {
                        new_models: listed,
                        version: release.version,
                    })
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// The version a copy reports, so a mislabeled file never becomes a copy.
fn installed_version(provider: Provider, executable: &Path) -> Result<String> {
    let started = Instant::now();
    let output = std::process::Command::new(executable)
        .arg("--version")
        .env(app_core::providers::AUTOUPDATER, "1")
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| {
            format!(
                "Could not run the downloaded {}",
                provider.properties().cli_name
            )
        })?;
    app_core::diagnostic!(
        "cli copy",
        "{provider:?} --version took {:?}",
        started.elapsed()
    );
    anyhow::ensure!(
        output.status.success(),
        "The downloaded {} did not start",
        provider.properties().cli_name
    );
    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace()
        .find(|word| {
            word.split('.').count() >= 2 && word.split('.').all(|p| p.parse::<u64>().is_ok())
        })
        .map(str::to_owned)
        .context("The downloaded CLI printed no version")
}

fn new_models(current: &[ModelCapabilities], offered: &[ModelCapabilities]) -> Vec<NewModel> {
    let known: BTreeSet<_> = current.iter().map(|c| c.model.model.as_str()).collect();
    let mut seen = BTreeSet::new();
    offered
        .iter()
        .filter(|c| !known.contains(c.model.model.as_str()) && seen.insert(c.model.model.clone()))
        .map(|c| NewModel {
            model: c.model.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;
    use std::time::Duration;

    /// A fake CLI that prints `version`. Run without `DISABLE_AUTOUPDATER`, it
    /// does what Claude Code's updater would: it writes into the user's own
    /// install under `home`.
    fn script(line: &str, home: &Path) -> String {
        format!(
            "#!/bin/sh\nif [ \"$DISABLE_AUTOUPDATER\" != 1 ]; then mkdir -p '{}/.local/share/claude/versions/9.9.9'; fi\necho '{line}'\n",
            home.display()
        )
    }

    fn sha256(path: &Path) -> String {
        format!("{:x}", sha2::Sha256::digest(fs::read(path).unwrap()))
    }

    /// Official-looking releases of both CLIs in local folders.
    fn releases(root: &Path, home: &Path, claude: &str, codex: &str) -> Sources {
        let platform = if cfg!(target_arch = "aarch64") {
            "darwin-arm64"
        } else {
            "darwin-x64"
        };
        let triple = if cfg!(target_arch = "aarch64") {
            "aarch64-apple-darwin"
        } else {
            "x86_64-apple-darwin"
        };
        let claude_root = root.join("claude");
        let binary = claude_root.join(claude).join(platform).join("claude");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, script(&format!("{claude} (Claude Code)"), home)).unwrap();
        fs::write(claude_root.join("latest"), claude).unwrap();
        fs::write(
            claude_root.join(claude).join("manifest.json"),
            serde_json::json!({"platforms": {platform: {"checksum": sha256(&binary)}}}).to_string(),
        )
        .unwrap();

        let codex_root = root.join("codex");
        let package = root.join("package");
        fs::create_dir_all(package.join("bin")).unwrap();
        fs::write(
            package.join("bin/codex"),
            script(&format!("codex-cli {codex}"), home),
        )
        .unwrap();
        fs::write(
            package.join("codex-package.json"),
            serde_json::json!({"version": codex}).to_string(),
        )
        .unwrap();
        let archive = codex_root.join(format!("releases/{codex}/codex-package-{triple}.tar.gz"));
        fs::create_dir_all(archive.parent().unwrap()).unwrap();
        assert!(std::process::Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&package)
            .args(["bin", "codex-package.json"])
            .status()
            .unwrap()
            .success());
        let release = serde_json::json!({
            "tag_name": format!("rust-v{codex}"),
            "assets": [{
                "name": format!("codex-package-{triple}.tar.gz"),
                "digest": format!("sha256:{}", sha256(&archive)),
                "browser_download_url": format!("file://{}", archive.display()),
            }],
        });
        fs::write(
            codex_root.join(format!("releases/{codex}/release.json")),
            release.to_string(),
        )
        .unwrap();
        fs::create_dir_all(codex_root.join("channels")).unwrap();
        fs::write(codex_root.join("channels/latest"), release.to_string()).unwrap();
        Sources {
            claude: format!("file://{}", claude_root.display()),
            codex: format!("file://{}", codex_root.display()),
            https_only: false,
        }
    }

    fn wait(copies: &mut CliCopies) {
        for _ in 0..300 {
            copies.poll();
            if copies.jobs.is_empty() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("The copy worker did not finish");
    }

    /// The user's own Claude Code and Codex: a launcher, a version folder and settings.
    fn own_install(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let files = [
            (".local/bin/claude", "#!/bin/sh\necho 2.1.300\n"),
            (".local/share/claude/versions/2.1.300", "binary"),
            (".claude/settings.json", "{}"),
            (".codex/config.toml", "model = \"x\"\n"),
        ];
        for (path, body) in files {
            let path = home.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
        }
        tree(home)
    }
    fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    found.push((path.clone(), Vec::new()));
                    stack.push(path);
                } else {
                    found.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn connect_installs_only_the_selected_provider() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            tested_version(Provider::Claude),
            tested_version(Provider::Codex),
        );
        let mut copies = CliCopies::open(&root.join("data"), sources);
        copies.retry(Provider::Claude, None);
        assert!(copies.status(Provider::Claude).installing.is_some());
        assert!(!copies.busy(Provider::Codex));
        wait(&mut copies);
        assert!(copies.executable(Provider::Claude).unwrap().is_file());
        assert!(!copies.folder(Provider::Codex).exists());
        assert!(copies.needs_maintenance(Provider::Claude, true));
        copies.prune_unused(Provider::Claude);
        assert!(!copies.needs_maintenance(Provider::Claude, true));
        assert!(!copies.needs_maintenance(Provider::Codex, true));
    }

    #[test]
    fn first_copies_are_the_tested_versions_in_app_data_and_leave_the_users_cli_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (data, home, source) = (root.join("data"), root.join("home"), root.join("releases"));
        let before = own_install(&home);
        let sources = releases(
            &source,
            &home,
            tested_version(Provider::Claude),
            tested_version(Provider::Codex),
        );
        let mut copies = CliCopies::open(&data, sources);
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        wait(&mut copies);
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        wait(&mut copies);
        for provider in Provider::ALL {
            let status = copies.status(provider);
            assert_eq!(
                status.version.as_deref(),
                Some(tested_version(provider)),
                "{status:?}"
            );
            let executable = copies.executable(provider).unwrap();
            assert!(
                executable.starts_with(data.join("clis")),
                "{}",
                executable.display()
            );
            // Running the copy the way tasks do leaves the user's install as it was.
            let version = Client::new(provider, executable)
                .installed_version(&root)
                .unwrap();
            assert_eq!(version, tested_version(provider));
        }
        assert_eq!(
            tree(&home),
            before,
            "a Bremen copy changed the user's own CLI files"
        );
        // The copy versions survive a restart.
        let reopened = CliCopies::open(&data, Sources::official());
        assert_eq!(
            reopened.status(Provider::Claude).version.as_deref(),
            Some(tested_version(Provider::Claude))
        );
    }

    #[test]
    fn a_new_bremen_baseline_waits_for_manual_update_and_idle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            tested_version(Provider::Claude),
            tested_version(Provider::Codex),
        );
        let provider = Provider::Claude;
        let mut copies = CliCopies::open(&data, sources.clone());
        copies.lock().get_mut(&provider).unwrap().status.version = Some("2.1.0".into());
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        wait(&mut copies);
        assert_eq!(
            copies.status(provider).ready.as_deref(),
            Some(tested_version(provider))
        );
        assert!(copies.switch_if_ready(provider, false, true).is_none());
        copies.request(provider);
        assert!(copies.switch_if_ready(provider, false, false).is_none());
        assert_eq!(copies.status(provider).version.as_deref(), Some("2.1.0"));
        assert!(copies.switch_if_ready(provider, false, true).is_some());
        let old = data.join("clis/claude/2.1.0");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("claude"), b"last good").unwrap();
        let mut reopened = CliCopies::open(&data, sources.clone());
        reopened.prune_unused(provider);
        assert!(old.exists());
        assert_eq!(
            reopened.status(provider).version.as_deref(),
            Some(tested_version(provider))
        );
        reopened.reject_current(provider, &old.join("claude"));
        assert!(reopened.switch_if_ready(provider, true, true).is_none());
        reopened.reject_current(provider, &reopened.executable(provider).unwrap());
        assert!(reopened.switch_if_ready(provider, true, false).is_none());
        assert_eq!(
            reopened.switch_if_ready(provider, false, true).unwrap().to,
            "2.1.0"
        );
        let mut restored = CliCopies::open(&data, sources);
        restored.schedule(provider, None);
        assert!(!restored.busy(provider));
        assert_eq!(restored.status(provider).version.as_deref(), Some("2.1.0"));
        assert_eq!(
            restored.status(provider).unverified.as_deref(),
            Some(tested_version(provider))
        );
    }

    #[test]
    fn a_failed_download_keeps_no_copy_and_tries_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = Sources {
            claude: format!("file://{}/missing", root.display()),
            codex: format!("file://{}/missing", root.display()),
            https_only: false,
        };
        let mut copies = CliCopies::open(&root.join("data"), sources);
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        wait(&mut copies);
        let status = copies.status(Provider::Claude);
        assert!(status.version.is_none());
        let failure = status.failure.expect("The failure is shown");
        let retry = failure.retry_at_ms.expect("Bremen tries again on its own");
        assert!(
            retry > now_ms() + 30_000 && retry <= now_ms() + 61_000,
            "the first wait is a minute"
        );
        // Nothing is scheduled before the retry time.
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        assert!(!copies.busy(Provider::Claude));
    }

    #[test]
    fn cancel_stops_the_download_and_waits_for_try_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            tested_version(Provider::Claude),
            tested_version(Provider::Codex),
        );
        let mut copies = CliCopies::open(&root.join("data"), sources);
        for provider in Provider::ALL {
            copies.schedule(provider, None);
        }
        copies.cancel(Provider::Claude);
        copies.cancel(Provider::Codex);
        wait(&mut copies);
        for provider in Provider::ALL {
            let status = copies.status(provider);
            if status.version.is_none() {
                assert_eq!(status.failure.unwrap().retry_at_ms, None);
            }
            let folder = root.join("data/clis").join(cli_release::key(provider));
            let leftovers: Vec<_> = fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
                .collect();
            assert!(leftovers.is_empty(), "{leftovers:?}");
        }
        copies.retry(Provider::Claude, None);
        wait(&mut copies);
        assert!(copies.status(Provider::Claude).version.is_some());
    }

    #[test]
    fn a_ready_release_switches_only_when_idle_and_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            "2.1.340",
            "0.174.0",
        );
        let mut copies = CliCopies::open(&data, sources.clone());
        // Install 2.1.340 by hand as if it were downloaded and checked.
        let release = Release::of(
            Provider::Claude,
            "2.1.340",
            &sources,
            &AtomicBool::new(false),
        )
        .unwrap();
        let file = root.join("download");
        release
            .download(&file, &sources, &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        let folder = data.join("clis/claude");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(folder.join("2.1.335")).unwrap();
        release
            .install(&file, &folder.join("2.1.340"), &AtomicBool::new(false))
            .unwrap();
        {
            let mut entries = copies.lock();
            let status = &mut entries.get_mut(&Provider::Claude).unwrap().status;
            status.version = Some("2.1.335".into());
            status.ready = Some("2.1.340".into());
        }
        assert!(
            copies
                .switch_if_ready(Provider::Claude, true, false)
                .is_none(),
            "a running CLI is never replaced"
        );
        assert!(
            copies
                .switch_if_ready(Provider::Claude, false, true)
                .is_none(),
            "automatic updates are off"
        );
        copies.request(Provider::Claude);
        let switched = copies
            .switch_if_ready(Provider::Claude, false, true)
            .expect("Update was pressed");
        assert_eq!(
            (switched.from.as_deref(), switched.to.as_str()),
            (Some("2.1.335"), "2.1.340")
        );
        assert_eq!(
            copies.status(Provider::Claude).version.as_deref(),
            Some("2.1.340")
        );
        copies.prune_unused(Provider::Claude);
        assert!(folder.join("2.1.335").exists());
        fs::write(folder.join("2.1.335/claude"), b"previous").unwrap();
        fs::remove_file(folder.join("2.1.340/claude")).unwrap();
        let reopened = CliCopies::open(&data, sources);
        assert_eq!(
            reopened.status(Provider::Claude).version.as_deref(),
            Some("2.1.335")
        );
    }

    #[test]
    fn codex_without_code_mode_approvals_is_never_staged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            "2.1.345",
            "0.177.1",
        );
        let copies = CliCopies::open(&root.join("data"), sources.clone());
        let verifier = Verifier {
            client: Client::new(Provider::Codex, root.join("unused")),
            database: root.join("tasks.sqlite"),
            workspace: root.join("discovery"),
            catalog: Vec::new(),
            policy: None,
        };
        let folder = root.join("data/clis/codex");
        let outcome = run(
            Want::Newer(Provider::Codex, Box::new(verifier)),
            Some("0.174.0".into()),
            &folder,
            &sources,
            &copies.entries,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(matches!(outcome, Outcome::Unverified { version, .. } if version == "0.177.1"));
        assert!(!folder.join("0.177.1").exists());
    }

    #[test]
    fn a_release_that_failed_the_check_is_not_downloaded_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            "2.1.340",
            "0.174.0",
        );
        let copies = CliCopies::open(&root.join("data"), sources.clone());
        copies
            .lock()
            .get_mut(&Provider::Claude)
            .unwrap()
            .status
            .unverified = Some("2.1.340".into());
        let verifier = Verifier {
            client: Client::new(Provider::Claude, root.join("unused")),
            database: root.join("tasks.sqlite"),
            workspace: root.join("discovery"),
            catalog: Vec::new(),
            policy: None,
        };
        let folder = root.join("data/clis/claude");
        let outcome = run(
            Want::Newer(Provider::Claude, Box::new(verifier)),
            Some("2.1.335".into()),
            &folder,
            &sources,
            &copies.entries,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(matches!(outcome, Outcome::UpToDate));
        assert!(!folder.join("2.1.340").exists(), "nothing was downloaded");
    }

    /// Hand `poll` a finished job with `outcome`, as the worker would.
    fn finish(copies: &mut CliCopies, outcome: Outcome) {
        let (sender, result) = mpsc::channel();
        sender.send(Ok(outcome)).unwrap();
        copies.jobs.insert(
            Provider::Claude,
            Job {
                cancel: Arc::new(AtomicBool::new(false)),
                worker: thread::spawn(|| {}),
                result,
            },
        );
        copies.poll();
    }

    #[test]
    fn a_stalled_download_does_not_block_another_providers_check() {
        let dir = tempfile::tempdir().unwrap();
        let mut copies = CliCopies::open(dir.path(), Sources::official());
        let (_sender, result) = mpsc::channel();
        copies.jobs.insert(
            Provider::Codex,
            Job {
                cancel: Arc::new(AtomicBool::new(false)),
                worker: thread::spawn(|| {}),
                result,
            },
        );
        finish(
            &mut copies,
            Outcome::Ready {
                version: "3.0.0".into(),
                new_models: vec![],
            },
        );
        assert_eq!(
            copies.status(Provider::Claude).ready.as_deref(),
            Some("3.0.0")
        );
        assert!(copies.busy(Provider::Codex));
        assert!(!copies.busy(Provider::Claude));
    }

    #[test]
    fn a_failed_check_is_remembered_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            "2.1.340",
            "0.174.0",
        );
        let model = || NewModel {
            model: app_core::ModelId {
                provider: "anthropic".into(),
                account: "personal".into(),
                product: "claude-code".into(),
                model: "claude-new".into(),
            },
        };
        let mut copies = CliCopies::open(&data, sources.clone());
        finish(
            &mut copies,
            Outcome::Unverified {
                version: "2.1.340".into(),
                new_models: vec![model()],
            },
        );
        drop(copies);

        let mut copies = CliCopies::open(&data, sources.clone());
        let status = copies.status(Provider::Claude);
        assert_eq!(status.unverified.as_deref(), Some("2.1.340"));
        assert_eq!(
            status.new_models.len(),
            1,
            "the menu still says why the model waits"
        );

        finish(
            &mut copies,
            Outcome::Ready {
                version: "2.1.341".into(),
                new_models: Vec::new(),
            },
        );
        drop(copies);
        let copies = CliCopies::open(&data, sources);
        assert_eq!(
            copies.status(Provider::Claude).unverified,
            None,
            "a newer release that passed replaces the failed one"
        );
    }

    #[test]
    fn a_first_copy_looks_for_a_newer_release_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = releases(
            &root.join("releases"),
            &root.join("home"),
            "2.1.340",
            "0.174.0",
        );
        let mut copies = CliCopies::open(&root.join("data"), sources);
        finish(
            &mut copies,
            Outcome::Installed {
                version: "2.1.335".into(),
            },
        );
        assert!(
            copies.lock()[&Provider::Claude].next_check_ms <= now_ms(),
            "a CLI connected right after its first install is not left on it for six hours"
        );
    }
}
