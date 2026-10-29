use super::isolation;
use super::isolation::Profile;
use super::native;
use super::protocol;
use super::protocol::{
    AntigravityEvent, AntigravityQuota, AntigravityQuotaRejection, AntigravityState, TurnStatus,
};
use super::session;
use crate::provider_io;
use crate::provider_io::{JsonLines, RPC_WAIT};
use crate::providers::compatibility::Check;
use crate::providers::{ChangedConnection, Client, Provider};
use crate::supervisor::{ProviderStop, RunningProcess};
use crate::{
    Assignment, Effort, EffortSupport, ModelCapabilities, ModelId, Outcome, Policy, StopEvidence,
    StopScope, Store, Usage,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
/// Usage is account-bound by the CLI's metadata envelope, without a config read.
pub(crate) fn read_account_usage(
    store: &mut Store,
    executable: &Path,
    account: &str,
) -> Result<()> {
    let root = session::account_directory(store, account)?.join("usage");
    let profile = Profile::usage(executable, root)?;
    let (observed, value) = profile.metadata("usage")?;
    ensure!(
        observed == account,
        "The Antigravity account changed while reading usage."
    );
    protocol::quota(account, &value, now()?)?;
    let previous: Option<AntigravityQuota> =
        store.provider_snapshot("google:antigravity-cli", account)?;
    // A usage response cannot renew billing-setting evidence from a connection or live session.
    let (enabled, checked) = previous.map_or((false, -1), |quota| {
        (quota.credits_enabled, quota.credits_checked_ms)
    });
    observe_quota_with_credits(store, account, &value, now()?, enabled, checked)?;
    Ok(())
}

pub(crate) const CLI_VERSIONS: &[&str] = &["1.2.14", "1.4.2"];
#[cfg(test)]
pub(super) const CLI_VERSION: &str = "1.2.14";
pub(super) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
pub(super) fn refresh(
    store: &mut Store,
    profile: &Profile,
    account: &str,
) -> Result<AntigravityQuota> {
    let (observed, settings) = profile
        .metadata("config")
        .context("Failed to read Antigravity subscription settings")?;
    ensure!(
        observed == account,
        "The Antigravity account changed while reading settings"
    );
    protocol::settings_with_credits(&settings, profile.native, profile.allow_credits)?;
    read_usage(store, profile, account, now()?)
}
pub(super) fn read_usage(
    store: &mut Store,
    profile: &Profile,
    account: &str,
    settings_at: i64,
) -> Result<AntigravityQuota> {
    let (observed, value) = profile
        .metadata("usage")
        .context("Failed to read Antigravity usage limits")?;
    ensure!(
        observed == account,
        "The Antigravity account changed while reading usage limits"
    );
    observe_quota_with_credits(
        store,
        account,
        &value,
        now()?,
        profile.allow_credits,
        settings_at,
    )
}

#[cfg(test)]
pub(super) fn observe_quota(
    store: &mut Store,
    account: &str,
    value: &Value,
    at: i64,
) -> Result<AntigravityQuota> {
    observe_quota_with_credits(store, account, value, at, false, at)
}
pub(super) fn observe_quota_with_credits(
    store: &mut Store,
    account: &str,
    value: &Value,
    at: i64,
    allow_credits: bool,
    settings_at: i64,
) -> Result<AntigravityQuota> {
    let quota = match protocol::quota(account, value, at) {
        Ok(mut quota) => {
            quota.credits_enabled = allow_credits;
            quota.credits_checked_ms = settings_at;
            quota
        }
        Err(error) => {
            if let Some(rejection) = error.downcast_ref::<AntigravityQuotaRejection>() {
                let rejected = AntigravityQuota {
                    display_windows: Some(protocol::display_windows(value, at)),
                    observations: Vec::new(),
                    credits_checked_ms: at,
                    credits_enabled: false,
                    unsupported: Some(rejection.clone()),
                };
                store.merge_provider_snapshot("google:antigravity-cli", account, |old| {
                    Ok(rejected.merge(old, at))
                })?;
            } else {
                let mut windows = Some(protocol::display_windows(value, at));
                if windows.as_ref().is_some_and(|w| !w.is_empty()) {
                    store.merge_provider_snapshot(
                        "google:antigravity-cli",
                        account,
                        |old: Option<AntigravityQuota>| {
                            let mut snapshot = old.unwrap_or(AntigravityQuota {
                                display_windows: None,
                                observations: Vec::new(),
                                credits_checked_ms: -1,
                                credits_enabled: false,
                                unsupported: None,
                            });
                            crate::presentation::merge_display_windows(
                                &mut windows,
                                &[],
                                snapshot.display_windows.take(),
                                &snapshot.observations,
                            );
                            snapshot.display_windows = windows;
                            Ok(snapshot)
                        },
                    )?;
                }
            }
            return Err(error);
        }
    };
    store.observe_quota_metadata(&quota.observations)?;
    store.merge_provider_snapshot("google:antigravity-cli", account, |old| {
        Ok(quota.merge(old, at))
    })
}
pub(super) fn user_message(input: &str) -> Value {
    json!({"event":"user","message":{"content":input}})
}
#[derive(Clone, Debug)]
pub struct AntigravityDiscovery {
    pub(super) executable: PathBuf,
    pub cli_version: String,
    pub(crate) rehearsal: Option<crate::providers::Rehearsal>,
    /// Every Antigravity check guards billing, approval, termination or the
    /// account, so this stays empty; the field keeps the connection evidence
    /// shape identical across providers.
    pub(crate) unverified: Vec<String>,
    pub(crate) role_tools: bool,
    pub account: String,
    pub models: Vec<String>,
    pub model_catalog: crate::providers::ModelCatalogDiagnostics,
    pub quota: AntigravityQuota,
}
impl AntigravityDiscovery {
    pub(crate) fn read_for_execution(
        store: &mut Store,
        client: &Client,
        allow_credits: bool,
    ) -> Result<Self> {
        let evidence = client
            .connection_evidence
            .as_ref()
            .context("Missing connection evidence")?;
        let version = client
            .cli_version
            .as_deref()
            .context("Missing connection version")?;
        let check = Check::new(Provider::Antigravity, version);
        let mut profile = Profile::with_credits(&client.executable, allow_credits)?;
        let (account, usage) = profile.metadata("usage")?;
        ensure!(
            client.account.as_deref() == Some(&account),
            "The signed-in account differs from the registered account. Check the connection."
        );
        let usage_at = now()?;
        // Account/settings/hooks affect billing and termination; only executable rehearsals are saved.
        // Preserve discovery's usage -> inherited hooks -> inherited config order on one prepared profile.
        check.require(
            "current inherited subscription settings",
            profile.verify_inherited_settings(&account),
        )?;
        let settings_at = now()?;
        check.prefer(
            super::inheritance::TERMINAL_SANDBOX,
            if profile.terminal_sandbox_replaced {
                Err(anyhow::anyhow!("replaced by the app's sandbox"))
            } else {
                Ok(())
            },
        );
        let role_tools = check
            .prefer(
                crate::role_tools::CAPABILITY,
                if evidence.role_tools {
                    profile.verify_role_configuration()
                } else {
                    Err(anyhow::anyhow!(
                        "The saved connection has no team-tool capability"
                    ))
                },
            )
            .is_some();
        let quota = observe_quota_with_credits(
            store,
            &account,
            &usage,
            usage_at,
            allow_credits,
            settings_at,
        )?;
        // Slash metadata has no version field; stat the verified executable again after all three reads.
        if !evidence.identity.is_current(version) {
            return Err(ChangedConnection.into());
        }
        Ok(Self {
            executable: client.executable.canonicalize()?,
            cli_version: version.to_owned(),
            rehearsal: client.rehearsal.clone(),
            unverified: check.unverified(),
            role_tools,
            account,
            models: serde_json::from_value(evidence.models.clone())?,
            model_catalog: client
                .model_catalog
                .clone()
                .context("Missing model catalog evidence")?,
            quota,
        })
    }

    #[must_use]
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        crate::selection::normalize_capabilities(self.models.iter().map(|model| {
            ModelCapabilities {
                default_effort: Some(Effort::ModelDefined),
                // 1.2.14 metadata exposes no inference speed tier. Legacy /fast
                // is a planning mode; runningLightSpeed controls animation.
                // Neither advertises a Fast tier, even as an unavailable choice.
                speeds: Vec::new(),
                unavailable_speeds: Vec::new(),
                unavailable_efforts: Vec::new(),
                model: ModelId {
                    provider: "google".into(),
                    account: self.account.clone(),
                    product: "antigravity-cli".into(),
                    model: model.clone(),
                },
                effort: EffortSupport::ModelDefined,
            }
        }))
    }
    /// Metadata only. Credentials stay in the official CLI and OS Keychain.
    pub fn read(store: &mut Store, executable: &Path) -> Result<Self> {
        Self::read_with_progress(store, executable, false, &mut |_| {})
    }
    pub(crate) fn read_with_progress(
        store: &mut Store,
        executable: &Path,
        allow_credits: bool,
        progress: &mut dyn FnMut(crate::providers::ConnectionStage),
    ) -> Result<Self> {
        Self::read_with_rehearsal(store, executable, allow_credits, None, progress)
    }
    pub(crate) fn read_with_rehearsal(
        store: &mut Store,
        executable: &Path,
        allow_credits: bool,
        saved: Option<&crate::providers::Rehearsal>,
        progress: &mut dyn FnMut(crate::providers::ConnectionStage),
    ) -> Result<Self> {
        use crate::providers::compatibility::Check;
        use crate::providers::Provider;
        let mut profile = Profile::with_credits(executable, allow_credits)?;
        let cli_version = Check::new(Provider::Antigravity, "unknown")
            .require("CLI version metadata", profile.version())?;
        let mut check = Check::new(Provider::Antigravity, &cli_version);
        let (account, settings) = check.require(
            "subscription account identity and configuration metadata",
            profile.metadata("config"),
        )?;
        check.require(
            "subscription billing and settings isolation",
            protocol::settings_with_credits(&settings, false, allow_credits),
        )?;
        let settings_at = now()?;
        progress(crate::providers::ConnectionStage::LoadingModels);
        let (model_account, models, model_catalog) =
            check.require("account-bound model catalog", profile.models())?;
        check.record_catalog(&model_catalog);
        check.require(
            "usable model catalog",
            if models.is_empty() {
                Err(anyhow::anyhow!("No usable Antigravity models"))
            } else {
                Ok(())
            },
        )?;
        check.require(
            "stable account identity",
            if model_account == account {
                Ok(())
            } else {
                Err(anyhow::anyhow!("account changed"))
            },
        )?;
        let quota = match read_usage(store, &profile, &account, settings_at) {
            Err(error) if error.is::<AntigravityQuotaRejection>() => return Err(error),
            result => check.require("subscription usage and billing evidence", result)?,
        };
        let receipt = crate::providers::Rehearsal::read(&cli_version, &[executable])?;
        // Profile reopen and empty-stream support are executable/version capabilities; hooks use current settings.
        let role_tools = if saved == Some(&receipt) {
            check.require(
                "current inherited subscription settings",
                profile.verify_inherited_settings(&account),
            )?;
            check.prefer(
                super::inheritance::TERMINAL_SANDBOX,
                if profile.terminal_sandbox_replaced {
                    Err(anyhow::anyhow!("replaced by the app's sandbox"))
                } else {
                    Ok(())
                },
            );
            check
                .prefer(
                    crate::role_tools::CAPABILITY,
                    profile.verify_role_configuration(),
                )
                .is_some()
        } else {
            // Exercise the same on-disk profile preparation and reopen as execution,
            // but remove this metadata-only probe when discovery ends.
            let probe = check.require(
                "account profile storage",
                (|| -> Result<_> {
                    let account_root = session::account_directory(store, &account)?;
                    Ok(tempfile::Builder::new()
                        .prefix("probe-")
                        .tempdir_in(account_root)?)
                })(),
            )?;
            let root = probe.path().join("profile");
            let created = check.require(
                "persistent profile creation",
                Profile::persistent(executable, allow_credits, root.clone(), false),
            )?;
            drop(created);
            profile = check.require(
                "persistent profile reopening",
                Profile::persistent(executable, allow_credits, root, true),
            )?;
            let workspace = profile.cwd.clone();
            let _bridge = check.require(
                "per-tool approval, completion and Stop hooks",
                profile.enable_native(&workspace, false, None, &account, None),
            )?;
            let (native_account, settings) = check.require(
                "persistent profile settings and account identity",
                profile.metadata("config"),
            )?;
            check.require(
                "persistent profile subscription billing and settings isolation",
                protocol::settings_with_credits(&settings, true, allow_credits),
            )?;
            check.require(
                "stable account identity",
                if native_account == account {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("account changed"))
                },
            )?;
            check.require(
                "stream initialization and process exit",
                profile.verify_stream(&models[0], &account),
            )?;
            check.prefer(
                super::inheritance::TERMINAL_SANDBOX,
                if profile.terminal_sandbox_replaced {
                    Err(anyhow::anyhow!("replaced by the app's sandbox"))
                } else {
                    Ok(())
                },
            );
            check
                .prefer(
                    crate::role_tools::CAPABILITY,
                    (|| {
                        let server = crate::role_tools::http::Server::bind(vec![])?;
                        profile.role_server(&server)?;
                        profile.verify_role_server(&server, &models[0], &account)
                    })(),
                )
                .is_some()
        };
        // A current optional configuration failure does not invalidate an earlier executable check.
        let rehearsal = (saved == Some(&receipt) || role_tools).then_some(receipt);
        // This private metadata profile never contains execution hooks or a task conversation.
        Profile::usage(
            executable,
            session::account_directory(store, &account)?.join("usage"),
        )?;
        Ok(Self {
            rehearsal,
            role_tools,
            unverified: check.unverified(),
            cli_version: check.version,
            executable: executable.canonicalize()?,
            account,
            models,
            model_catalog,
            quota,
        })
    }
}
pub struct AntigravityAttempt {
    pub(super) running: Option<RunningProcess>,
    pub(super) wire: JsonLines,
    pub(super) profile: Profile,
    pub(super) assignment: Assignment,
    pub(super) policy: Policy,
    pub(super) state: AntigravityState,
    pub(super) events: VecDeque<AntigravityEvent>,
    pub(super) native: native::NativeState,
    pub(super) usage_baseline: Option<Usage>,
    pub(super) session_instruction_bytes: u64,
    pub(crate) tools: Option<crate::role_tools::http::Server>,
}
impl AntigravityAttempt {
    #[must_use]
    pub fn state(&self) -> &AntigravityState {
        &self.state
    }
    #[must_use]
    pub fn session_instruction_bytes(&self) -> u64 {
        self.session_instruction_bytes
    }
    pub fn saved(store: &Store, id: i64) -> Result<Option<AntigravityState>> {
        store.provider_state(id)
    }
    pub fn connect_native(
        store: &mut Store,
        id: i64,
        discovery: &AntigravityDiscovery,
    ) -> Result<Self> {
        let attempt = store.attempt(id)?;
        let previous = session::previous(store, &attempt, &discovery.cli_version)?;
        let rules = isolation::rule_file(&crate::orchestration::session_instructions(
            store, &attempt,
        )?);
        let tool_specs = crate::role_tools::Tools::for_attempt(store, &attempt)?;
        ensure!(
            !tool_specs.enabled() || discovery.role_tools,
            "This CLI cannot lead"
        );
        let assignment = attempt.assignment;
        assignment.selected_effort(&discovery.capabilities())?;
        ensure!(
            assignment.model.account == discovery.account
                && discovery.models.contains(&assignment.model.model),
            "The assigned Antigravity account or model differs from discovery"
        );
        let mut policy = store.admission_policy(id)?;
        discovery.quota.authorize(&assignment, &policy, now()?)?;
        let profile_id = previous.as_ref().and_then(|s| s.profile_id).unwrap_or(id);
        let root = session::profile_directory(
            store,
            attempt.task_id,
            &assignment.model.account,
            profile_id,
        )?;
        let mut profile = Profile::persistent(
            &discovery.executable,
            policy.allows_credits(
                crate::providers::Provider::Antigravity,
                &assignment.model.account,
            ),
            root,
            previous.is_some(),
        )?;
        ensure!(
            profile.version()? == discovery.cli_version,
            "Antigravity changed after capability verification; reconnect the CLI"
        );
        let workspace = store.task(attempt.task_id)?.workspace;
        let git = crate::git_protection::GitProtection::prepare(store, attempt.task_id)?;
        let bridge = profile.enable_native(
            &workspace,
            assignment.writes_workspace,
            git.as_ref(),
            &discovery.account,
            Some(&rules),
        )?;
        let tools = if tool_specs.enabled() {
            let server = crate::role_tools::http::Server::bind(tool_specs.specs)?;
            profile.role_server(&server)?;
            profile.verify_role_server(&server, &assignment.model.model, &discovery.account)?;
            Some(server)
        } else {
            None
        };
        profile.protect_other_profiles(&session::directory(store))?;
        let mut native = native::NativeState::new(bridge);
        native.last_started = previous.as_ref().and_then(|s| s.last_tool_step);
        let quota = refresh(store, &profile, &discovery.account)?;
        store.refresh_policy(attempt.task_id, &mut policy)?;
        quota.authorize(&assignment, &policy, now()?)?;
        let mut args = vec![
            "--model".into(),
            assignment.model.model.clone(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--print-timeout".into(),
            "0".into(),
            "-p".into(),
            "".into(),
        ];
        if let Some(state) = &previous {
            args.extend(["--conversation".into(), state.session_id.clone()]);
        }
        let mut running = RunningProcess::spawn(store, id, profile.command(&args))?;
        let mut wire = JsonLines::try_new(
            running
                .take_stdin()
                .context("Antigravity input is unavailable")?,
            running
                .take_stdout()
                .context("Antigravity output is unavailable")?,
            running
                .take_stderr()
                .context("Antigravity error output is unavailable")?,
        )?;
        wire.observe_diagnostics(protocol::diagnostic);
        let mut this = Self {
            running: Some(running),
            wire,
            profile,
            assignment,
            policy,
            state: AntigravityState {
                attempt_id: id,
                cli_version: discovery.cli_version.clone(),
                account: discovery.account.clone(),
                session_id: String::new(),
                turn_status: None,
                turns_started: 0,
                reported_turns: previous.as_ref().map_or(0, |s| s.reported_turns),
                quota,
                usage: None,
                usage_current: false,
                isolation_verified: false,
                protocol_failed: false,
                turn_id: None,
                fully_idle: false,
                settled_turn: None,
                deferred_turns: Vec::new(),
                profile_id: Some(profile_id),
                session_ready: false,
                session_workspace: Some(workspace),
                conversation_usage: None,
                last_tool_step: None,
                resumed: previous.is_some(),
            },
            events: VecDeque::new(),
            usage_baseline: previous.as_ref().and_then(|s| s.conversation_usage.clone()),
            native,
            session_instruction_bytes: rules.len() as u64,
            tools,
        };
        store.save_provider_state(id, &this.state)?;
        let deadline = Instant::now() + RPC_WAIT;
        let mut account = None;
        while account.is_none() || this.state.session_id.is_empty() {
            let next = this
                .wire
                .next(deadline.saturating_duration_since(Instant::now()));
            if next.is_err()
                && (attempt.question_for.is_some() || store.conversation_run(attempt.id)?.is_some())
                && this.state.resumed
                && this.state.turns_started == 0
                && this.wire.output_closed()
            {
                let proof = this
                    .running
                    .as_mut()
                    .context("The Antigravity process is missing")?
                    .stop(
                        store,
                        Outcome::Failed,
                        ProviderStop {
                            scope: StopScope::AllWriters,
                            attempt_id: Some(id),
                            provider_finished: true,
                            external_writers_stopped: true,
                            detail:
                                "The resumed CLI closed its output before a user turn was submitted"
                                    .into(),
                            confirmed_by: None,
                        },
                    )?;
                ensure!(
                    proof.confirmed(),
                    "The unavailable session still requires cleanup"
                );
                return Err(crate::providers::ResumeUnavailable.into());
            }
            let v = next?.ok_or_else(|| {
                provider_io::protocol_failure("Timed out waiting for Antigravity initialization")
            })?;
            match protocol::text(&v, "event")? {
                "host_account" => {
                    protocol::same_account(&mut account, &v)?;
                    ensure!(
                        account.as_deref() == Some(this.state.account.as_str()),
                        "The running Antigravity account differs from the assignment"
                    );
                }
                "init" => {
                    ensure!(
                        this.state.session_id.is_empty()
                            && v.pointer("/init/model").and_then(Value::as_str)
                                == Some(this.assignment.model.model.as_str())
                            && v.pointer("/init/cwd").and_then(Value::as_str)
                                == this.profile.cwd.to_str()
                            && v.pointer("/init/json_schema").is_none_or(Value::is_null),
                        "Antigravity did not apply the execution settings"
                    );
                    this.state.session_id = protocol::text(&v, "conversation_id")?.into();
                    ensure!(
                        previous
                            .as_ref()
                            .is_none_or(|s| s.session_id == this.state.session_id),
                        "Antigravity did not resume the requested conversation"
                    );
                }
                _ => {
                    anyhow::bail!("Model execution was detected before Antigravity initialization")
                }
            }
            if Instant::now() >= deadline {
                return Err(provider_io::protocol_failure(
                    "Antigravity initialization timed out",
                ));
            }
        }
        this.state.isolation_verified = true;
        store.save_provider_state(id, &this.state)?;
        Ok(this)
    }
    pub(super) fn fail(&mut self, store: &mut Store) -> Result<()> {
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    pub(super) fn refresh(&mut self, store: &mut Store) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        // A separate admission query cannot invalidate a terminal execution receipt.
        self.state.quota = refresh(store, &self.profile, &self.state.account)?;
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
    }
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<u64> {
        ensure!(!input.trim().is_empty(), "The Antigravity request is empty");
        let prompt = format!(
            "Task workspace: {}\nTask: {input}",
            store
                .task(store.attempt(self.state.attempt_id)?.task_id)?
                .workspace
                .display()
        );
        self.submit(store, &prompt)
    }
    pub(super) fn submit(&mut self, store: &mut Store, input: &str) -> Result<u64> {
        ensure!(
            !input.trim().is_empty()
                && self.running.is_some()
                && self.state.isolation_verified
                && !self.state.protocol_failed
                && self.state.turn_status != Some(TurnStatus::Running)
                && self.events.is_empty(),
            "Could not start the Antigravity turn"
        );
        let message = user_message(input);
        JsonLines::validate_request(&message)?;
        let deferred = self
            .state
            .turn_id
            .as_ref()
            .is_some_and(|t| self.state.deferred_turns.contains(t))
            && self.native_turn_quiet();
        // An unsent turn restores the previous turn's settled evidence.
        let stop_seen = self.native.stop_seen;
        ensure!(
            self.state.turns_started == 0
                || (self.state.fully_idle && self.state.settled_turn == self.state.turn_id)
                || deferred,
            "Confirm that the previous Antigravity turn has stopped writing"
        );
        self.native.clear_turn()?;
        if let Err(error) = self.refresh(store) {
            self.native.stop_seen = stop_seen;
            return Err(error);
        }
        let previous = self.state.clone();
        self.state.turns_started = self
            .state
            .turns_started
            .checked_add(1)
            .context("The Antigravity turn counter overflowed")?;
        self.state.turn_status = Some(TurnStatus::Running);
        self.state.usage_current = false;
        self.state.turn_id = Some(format!(
            "{}:{}:{}",
            self.state.session_id, self.state.attempt_id, self.state.turns_started
        ));
        self.state.fully_idle = false;
        self.state.settled_turn = None;
        let mut sent = false;
        let result = store.activate_provider_turn(
            self.state.attempt_id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
            || {
                sent = true;
                self.wire.send(&message)
            },
        );
        if !sent {
            self.state = previous;
            self.native.stop_seen = stop_seen;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        if result.is_err() && sent {
            self.fail(store)?;
        }
        result?;
        Ok(self.state.turns_started)
    }
    /// Queues an event for the next `poll_event`. A lead waiting on a role is not
    /// polled until the role ends, so everything read meanwhile stays queued, in order.
    pub(super) fn emit(&mut self, event: AntigravityEvent) {
        self.events.push_back(event);
    }
    pub fn next_event(
        &mut self,
        store: &mut Store,
        wait: Duration,
    ) -> Result<Option<AntigravityEvent>> {
        self.poll_event(store, wait, false).map(|(event, _)| event)
    }
    pub(crate) fn poll_event(
        &mut self,
        store: &mut Store,
        wait: Duration,
        drain: bool,
    ) -> Result<(Option<AntigravityEvent>, bool)> {
        // An accepted approval must not overtake a partially received terminal
        // or account event. Wait only for unfinished transport input.
        let wait = if drain && !self.wire.has_partial_frame() {
            Duration::ZERO
        } else {
            wait
        };
        let deadline = Instant::now() + wait;
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok((Some(event), false));
            }
            let result = (|| {
                self.refresh_native_quota(store)?;
                let fds = self.native.bridge.fds();
                let v = self
                    .wire
                    .next_with_fds(deadline.saturating_duration_since(Instant::now()), fds)?;
                let idle =
                    v.is_none() && !self.wire.has_partial_frame() && !self.wire.output_closed();
                if let Some(v) = v {
                    self.handle(store, v)?;
                }
                self.native_hooks(store)?;
                Ok(idle)
            })();
            let idle = match result {
                Ok(idle) => idle,
                Err(error) => {
                    self.fail(store)?;
                    return Err(error);
                }
            };
            if let Some(event) = self.events.pop_front() {
                return Ok((Some(event), false));
            }
            if drain || Instant::now() >= deadline {
                return Ok((None, idle));
            }
        }
    }
    pub(super) fn handle(&mut self, store: &mut Store, v: Value) -> Result<()> {
        match protocol::text(&v, "event")? {
            "host_account" => {
                let mut account = Some(self.state.account.clone());
                protocol::same_account(&mut account, &v)?;
                return Ok(());
            }
            "step_update" => {
                let step = &v["step_update"];
                ensure!(
                    self.state.turn_status == Some(TurnStatus::Running)
                        && protocol::text(step, "conversation_id")? == self.state.session_id,
                    "The Antigravity event belongs to another turn"
                );
                if matches!(
                    protocol::text(step, "step_type")?,
                    "tool" | "finish" | "subagent"
                ) {
                    self.native_step(store, step)?;
                    return store.save_provider_state(self.state.attempt_id, &self.state);
                }
                if matches!(
                    step["step_type"].as_str(),
                    Some("checkpoint" | "system_message")
                ) {
                    ensure!(
                        step.get("tool_name").is_none()
                            && step.get("tool_info").is_none()
                            && matches!(protocol::text(step, "state")?, "ACTIVE" | "DONE"),
                        "Invalid internal Antigravity state event"
                    );
                    return Ok(());
                }
                ensure!(
                    step.get("tool_name")
                        .is_none_or(|v| v.as_str() == Some("finish"))
                        && (matches!(
                            protocol::text(step, "step_type")?,
                            "user_input" | "agent_response" | "finish"
                        ) || (protocol::text(step, "step_type")? == "tool"
                            && step["tool_name"] == "finish"
                            && step
                                .pointer("/tool_info/name")
                                .is_none_or(|v| v.as_str() == Some("finish")))),
                    "Antigravity sent an unauthorized step: {} / {}",
                    protocol::text(step, "step_type")?
                        .chars()
                        .take(64)
                        .collect::<String>(),
                    step.get("tool_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(64)
                        .collect::<String>()
                );
                if let Some(delta) = step
                    .get("text_delta")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.emit(AntigravityEvent::Text(delta.into()));
                }
                // Text and informational steps do not change durable state.
                return Ok(());
            }
            "result" => self.result(store, &v["result"])?,
            _ => anyhow::bail!("Unverified Antigravity event"),
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    pub(super) fn result(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && protocol::text(v, "conversation_id")? == self.state.session_id,
            "The Antigravity termination response belongs to another turn"
        );
        let status = protocol::text(v, "status")?;
        ensure!(
            matches!(
                status,
                "SUCCESS" | "ERROR" | "CANCELED" | "INTERRUPTED" | "INVALID"
            ),
            "Could not confirm Antigravity termination"
        );
        let turns = v["num_turns"]
            .as_u64()
            .context("The cumulative Antigravity turn count is missing")?;
        ensure!(
            turns >= self.state.reported_turns
                && (status != "SUCCESS" || turns > self.state.reported_turns),
            "The Antigravity termination response was duplicated or regressed"
        );
        self.state.reported_turns = turns;
        self.state.last_tool_step = self.native.last_started;
        if let Some(usage) =
            protocol::usage(&self.state.session_id, &self.assignment.model.model, v)?
        {
            // Failed/cancelled envelopes may contain placeholder zero counters.
            if status == "SUCCESS"
                || usage.input_tokens != Some(0)
                || usage.output_tokens != Some(0)
            {
                let total = usage;
                let usage = session::usage_since(&total, self.usage_baseline.as_ref())?;
                self.state.conversation_usage = Some(total);
                let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
                store.record_usage(self.state.attempt_id, seq, usage.clone())?;
                self.emit(AntigravityEvent::Usage(usage.clone()));
                self.state.usage = Some(usage);
                self.state.usage_current = status == "SUCCESS";
            }
        }
        let stopping = store
            .attempt(self.state.attempt_id)?
            .stop_requested
            .is_some();
        let turn_status = if stopping || matches!(status, "CANCELED" | "INTERRUPTED") {
            TurnStatus::Interrupted
        } else if status == "SUCCESS" {
            TurnStatus::Completed
        } else {
            TurnStatus::Failed
        };
        self.state.turn_status = Some(turn_status);
        let denied = protocol::denied_actions(v)?;
        let summary = if status == "SUCCESS" && !stopping {
            match protocol::denial_report(&denied, &self.native.denied_commands) {
                // A soft-denied turn ends with an empty response.
                Some(denial) => match v["response"]
                    .as_str()
                    .context("Missing Antigravity field: response")?
                    .trim_end()
                {
                    "" => denial,
                    response => format!("{response}\n\n{denial}"),
                },
                None => protocol::text(v, "response")?.to_owned(),
            }
        } else {
            String::new()
        };
        self.emit(AntigravityEvent::Turn {
            number: self.state.turns_started,
            status: turn_status,
            summary,
        });
        Ok(())
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        if self.state.turn_status == Some(TurnStatus::Running) {
            self.running
                .as_mut()
                .context("The Antigravity process is missing")?
                .interrupt(store, outcome)?;
        } else {
            store.request_stop(self.state.attempt_id, outcome)?;
        }
        self.wire.close_input();
        Ok(())
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        self.close_with_cleanup(store, None)
    }
    pub(crate) fn close_with_cleanup(
        &mut self,
        store: &mut Store,
        cleanup: Option<&mut crate::providers::WriterCleanup<'_>>,
    ) -> Result<StopEvidence> {
        if self
            .running
            .as_ref()
            .is_some_and(RunningProcess::has_pending_finish)
        {
            return self.finish_closed(store, ProviderStop::default());
        }
        ensure!(
            self.running.is_some() && self.state.turn_status != Some(TurnStatus::Running),
            "Wait for the Antigravity turn to finish before closing the connection"
        );
        if self.state.turn_status != Some(TurnStatus::Completed)
            && store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_none()
        {
            store.request_stop(self.state.attempt_id, Outcome::Failed)?;
        }
        self.wire.close_input();
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let running = self.running.as_mut().context("missing provider process")?;
            let exited = running.poll(store)?.is_some();
            // Owned children can keep output pipes open after the provider exits.
            if exited && cleanup.is_some() {
                running.cleanup_owned(store)?;
            }
            if exited && self.wire.output_closed() {
                break;
            }
            if Instant::now() >= deadline {
                return self.abort(store, Outcome::Failed);
            }
            match self.wire.next(Duration::from_millis(20)) {
                Ok(Some(value)) => {
                    if let Err(error) = self.handle(store, value) {
                        self.fail(store)?;
                        return Err(error);
                    }
                }
                Ok(None) => {}
                Err(_) if self.wire.output_closed() => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => {
                    self.fail(store)?;
                    return Err(error);
                }
            }
        }
        if let Some(cleanup) = cleanup {
            let receipt = cleanup(
                store,
                self.running.as_mut().context("missing provider process")?,
            )?;
            self.confirm_native_stop(store, &receipt)?;
        }
        // app-owned processes are cleaned by the supervisor; external service
        // and application effects are outside this receipt.
        let writers_settled = self.state.isolation_verified
            && !self.state.protocol_failed
            && (self.state.turns_started == 0
                || (self.native_terminal_ready() && self.state.settled_turn == self.state.turn_id))
            && self.state.deferred_turns.is_empty();
        let provider = ProviderStop {
            scope: StopScope::OwnedProcesses,
            attempt_id: Some(self.state.attempt_id),
            provider_finished: (self.state.turns_started == 0 || self.state.turn_status.is_some())
                && !self.state.protocol_failed
                && writers_settled,
            external_writers_stopped: false,
            detail: "Provider terminal state, pending tools and queues checked; app-owned processes are cleaned by the supervisor. External service and application effects are outside this receipt.".into(),
            confirmed_by: None,
        };
        if provider.provider_finished
            && (provider.scope == StopScope::OwnedProcesses || provider.external_writers_stopped)
            && self.state.usage_current
            && self.state.turn_status == Some(TurnStatus::Completed)
        {
            if let Some(usage) = &mut self.state.usage {
                usage.is_final = true;
                let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
                store.record_usage(self.state.attempt_id, seq, usage.clone())?;
            }
        }
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.finish_closed(store, provider)
    }
    fn finish_closed(&mut self, store: &mut Store, provider: ProviderStop) -> Result<StopEvidence> {
        let evidence = self
            .running
            .as_mut()
            .context("The Antigravity process is missing")?
            .finish_with(store, provider, |store, outcome, evidence| {
                let attempt = store.attempt(self.state.attempt_id)?;
                if evidence.confirmed()
                    && outcome == Outcome::Succeeded
                    && (self.assignment.writes_workspace
                        || attempt.parent_attempt.is_some()
                        || attempt.question_for.is_some())
                    && self.state.fully_idle
                    && self.state.usage_current
                    && self.state.turn_status == Some(TurnStatus::Completed)
                    && attempt.stop_requested.is_none()
                {
                    self.state.session_ready = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                }
                Ok(())
            })?;
        self.running = None;
        Ok(evidence)
    }
    pub fn abort(&mut self, store: &mut Store, outcome: Outcome) -> Result<StopEvidence> {
        self.fail(store)?;
        let evidence = self
            .running
            .as_mut()
            .context("The Antigravity process is missing")?
            .stop(store, outcome, ProviderStop::default())?;
        Ok(evidence)
    }
}

#[cfg(test)]
pub(crate) fn git_fixture_sandbox(
    root: &Path,
    workspace: &Path,
    metadata: &[PathBuf],
) -> Result<String> {
    isolation::native_sandbox(root, workspace, true, metadata)
}
