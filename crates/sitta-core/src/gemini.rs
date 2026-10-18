//! Pinned Antigravity CLI subscription transport with host-gated native tools.
//! The CLI keeps its Keychain login, but receives a private immutable configuration
//! and a macOS write/exec sandbox. Native runs resolve the assigned workspace.
mod bridge;
mod inheritance;
mod isolation;
mod native;
mod protocol;
mod session;
mod transcript;
use crate::{
    file_tools as files,
    provider_io::{JsonLines, RPC_WAIT},
    supervisor::{ProviderStop, RunningProcess},
    *,
};
use anyhow::{ensure, Context, Result};
use isolation::Profile;
pub use native::GeminiApproval;
use protocol::text;
pub use protocol::{GeminiEvent, GeminiQuota, GeminiQuotaRejection, GeminiState, TurnStatus};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub(crate) const CLI_VERSION: &str = "1.2.14";
fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn refresh(store: &mut Store, profile: &Profile, account: &str) -> Result<GeminiQuota> {
    let (observed, settings) = profile
        .metadata("config")
        .context("Failed to read Gemini subscription settings")?;
    ensure!(
        observed == account,
        "The Gemini account changed while reading settings"
    );
    protocol::settings_with_credits(&settings, profile.native, profile.allow_credits)?;
    read_usage(store, profile, account, now()?)
}
fn read_usage(
    store: &mut Store,
    profile: &Profile,
    account: &str,
    settings_at: i64,
) -> Result<GeminiQuota> {
    let (observed, value) = profile
        .metadata("usage")
        .context("Failed to read Gemini usage limits")?;
    ensure!(
        observed == account,
        "The Gemini account changed while reading usage limits"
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
fn observe_quota(store: &mut Store, account: &str, value: &Value, at: i64) -> Result<GeminiQuota> {
    observe_quota_with_credits(store, account, value, at, false, at)
}
fn observe_quota_with_credits(
    store: &mut Store,
    account: &str,
    value: &Value,
    at: i64,
    allow_credits: bool,
    settings_at: i64,
) -> Result<GeminiQuota> {
    let quota = match protocol::quota(account, value, at) {
        Ok(mut quota) => {
            quota.credits_enabled = allow_credits;
            quota.credits_checked_ms = settings_at;
            quota
        }
        Err(error) => {
            if let Some(rejection) = error.downcast_ref::<GeminiQuotaRejection>() {
                let rejected = GeminiQuota {
                    display_windows: Some(protocol::display_windows(value, at)),
                    observations: Vec::new(),
                    credits_checked_ms: at,
                    credits_enabled: false,
                    blocked_until_ms: None,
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
                        |old: Option<GeminiQuota>| {
                            let mut snapshot = old.unwrap_or(GeminiQuota {
                                display_windows: None,
                                observations: Vec::new(),
                                credits_checked_ms: -1,
                                credits_enabled: false,
                                blocked_until_ms: None,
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
    store.merge_provider_snapshot("google:antigravity-cli", account, |old| {
        Ok(quota.merge(old, at))
    })
}
fn user_message(input: &str) -> Value {
    json!({"event":"user","message":{"content":input}})
}
fn file_results(mut replies: Vec<Value>) -> Result<String> {
    loop {
        let input = format!("Sitta file action results (zero-based action indices): {}\nContinue the task. Use finish with actions and summary. Return actions=[] when done.", serde_json::to_string(&replies)?);
        if JsonLines::validate_request(&user_message(&input)).is_ok() {
            return Ok(input);
        }
        // Reads are repeatable; preserve every write receipt and error. Do not
        // truncate file contents into an apparently complete read or split a
        // tool reply over unsolicited model turns.
        let reply = replies
            .iter_mut()
            .rev()
            .find(|r| r.pointer("/result/content").is_some_and(Value::is_string))
            .context("The Gemini file result exceeds the transport limit")?;
        *reply = json!({"action":reply["action"],"error":"Read content omitted because the combined reply exceeds the transport limit. Request this file again in a smaller batch."});
    }
}
#[derive(Clone, Debug)]
pub struct GeminiDiscovery {
    pub(crate) cli_version: String,
    executable: PathBuf,
    pub account: String,
    pub models: Vec<String>,
    pub model_catalog: crate::providers::ModelCatalogDiagnostics,
    pub quota: GeminiQuota,
}
impl GeminiDiscovery {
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
        use crate::providers::{compatibility::Check, Provider};
        let mut profile = Profile::with_credits(executable, allow_credits)?;
        let cli_version = Check::new(Provider::Gemini, "unknown")
            .require("CLI version metadata", profile.version())?;
        let mut check = Check::new(Provider::Gemini, &cli_version);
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
                Err(anyhow::anyhow!("No usable Gemini models"))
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
        let quota = check.require(
            "subscription usage and billing evidence",
            read_usage(store, &profile, &account, settings_at),
        )?;
        let workspace = profile.cwd.clone();
        let _bridge = check.require(
            "per-tool approval, completion and Stop hooks",
            profile.enable_native(
                &workspace,
                false,
                None,
                &account,
                "Read-only metadata verification",
            ),
        )?;
        let (native_account, settings) = check.require(
            "native settings and account identity",
            profile.metadata("config"),
        )?;
        check.require(
            "native subscription billing and settings isolation",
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
        Ok(Self {
            cli_version: check.version,
            executable: executable.canonicalize()?,
            account,
            models,
            model_catalog,
            quota,
        })
    }
}
pub struct GeminiAttempt {
    running: Option<RunningProcess>,
    wire: JsonLines,
    profile: Profile,
    assignment: Assignment,
    policy: Policy,
    state: GeminiState,
    events: VecDeque<GeminiEvent>,
    continuation: Option<String>,
    transcript: transcript::Transcript,
    native: Option<native::NativeState>,
    usage_baseline: Option<Usage>,
}
impl GeminiAttempt {
    pub fn state(&self) -> &GeminiState {
        &self.state
    }
    pub fn saved(store: &Store, id: i64) -> Result<Option<GeminiState>> {
        store.provider_state(id)
    }
    /// Legacy Sitta-owned file tools. New hosts should use `connect_native` and
    /// implement native approval and termination confirmation.
    #[deprecated(note = "use connect_native with native approvals and cleanup evidence")]
    pub fn connect(store: &mut Store, id: i64, discovery: &GeminiDiscovery) -> Result<Self> {
        Self::connect_mode(store, id, discovery, false)
    }
    pub fn connect_native(store: &mut Store, id: i64, discovery: &GeminiDiscovery) -> Result<Self> {
        Self::connect_mode(store, id, discovery, true)
    }
    fn connect_mode(
        store: &mut Store,
        id: i64,
        discovery: &GeminiDiscovery,
        native_tools: bool,
    ) -> Result<Self> {
        let attempt = store.attempt(id)?;
        let previous = if native_tools {
            session::previous(store, &attempt, &discovery.cli_version)?
        } else {
            None
        };
        let assignment = attempt.assignment;
        assignment.selected_effort(&discovery.capabilities())?;
        ensure!(
            assignment.model.account == discovery.account
                && discovery.models.contains(&assignment.model.model),
            "The assigned Gemini account or model differs from discovery"
        );
        let policy = store.admission_policy(id)?;
        discovery.quota.authorize(&assignment, &policy, now()?)?;
        let mut profile = Profile::with_credits(
            &discovery.executable,
            policy.allows_credits(
                crate::providers::Provider::Gemini,
                &assignment.model.account,
            ),
        )?;
        ensure!(
            profile.version()? == discovery.cli_version,
            "Antigravity changed after capability verification; reconnect the CLI"
        );
        if let Some(state) = &previous {
            session::restore(store, &profile, state)?;
        }
        let native = if native_tools {
            let workspace = store.task(attempt.task_id)?.workspace;
            // The task's linked worktree stores its index/refs/objects outside
            // the work directory. Admit only the recorded, validated repository
            // metadata, never the source working files or arbitrary extra roots.
            let git_metadata = store
                .git_workspace(attempt.task_id)?
                .and_then(|g| g.worktree)
                .map(|w| w.common_directory);
            let bridge = profile.enable_native(
                &workspace,
                assignment.writes_workspace,
                git_metadata.as_deref(),
                &discovery.account,
                &native::child_instructions(store, &assignment, &workspace)?,
            )?;
            if assignment.writes_workspace {
                profile.protect(&session::directory(store))?;
            }
            let mut native = native::NativeState::new(bridge, workspace);
            native.last_started = previous.as_ref().and_then(|s| s.last_tool_step);
            Some(native)
        } else {
            None
        };
        let quota = refresh(store, &profile, &discovery.account)?;
        quota.authorize(&assignment, &policy, now()?)?;
        let mut args = vec![
            "--agent".into(),
            "sitta".into(),
            "--model".into(),
            assignment.model.model.clone(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--print-timeout".into(),
            "0".into(),
            "--disable-slash-commands".into(),
            "--json-schema".into(),
            serde_json::to_string(&protocol::schema())?,
            "-p".into(),
            "".into(),
        ];
        if native_tools {
            // Headless cannot receive permission replies. Every tool is instead
            // blocked by the verified, immutable PreToolUse socket gate.
            args.push("--dangerously-skip-permissions".into());
        }
        if let Some(state) = &previous {
            args.extend(["--conversation".into(), state.session_id.clone()]);
        }
        let mut running = RunningProcess::spawn(store, id, profile.command(&args))?;
        let mut wire = JsonLines::new(
            running
                .take_stdin()
                .context("Gemini input is unavailable")?,
            running
                .take_stdout()
                .context("Gemini output is unavailable")?,
            running
                .take_stderr()
                .context("Gemini error output is unavailable")?,
        )?;
        wire.observe_diagnostics(protocol::diagnostic);
        let mut this = Self {
            running: Some(running),
            wire,
            profile,
            assignment,
            policy,
            state: GeminiState {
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
                native_tools,
                turn_id: None,
                fully_idle: false,
                settled_turn: None,
                deferred_turns: Vec::new(),
                session_digest: None,
                session_workspace: native_tools
                    .then(|| store.task(attempt.task_id).map(|t| t.workspace))
                    .transpose()?,
                conversation_usage: None,
                transcript_step: None,
                last_tool_step: None,
            },
            events: VecDeque::new(),
            continuation: None,
            transcript: previous
                .as_ref()
                .map_or_else(transcript::Transcript::default, |s| {
                    transcript::Transcript::resume(s.transcript_step)
                }),
            usage_baseline: previous.as_ref().and_then(|s| s.conversation_usage.clone()),
            native,
        };
        store.save_provider_state(id, &this.state)?;
        let deadline = Instant::now() + RPC_WAIT;
        let mut account = None;
        while account.is_none() || this.state.session_id.is_empty() {
            let v = this
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))?
                .context("Timed out waiting for Gemini initialization")?;
            match text(&v, "event")? {
                "sitta_account" => {
                    protocol::same_account(&mut account, &v)?;
                    ensure!(
                        account.as_deref() == Some(this.state.account.as_str()),
                        "The running Gemini account differs from the assignment"
                    );
                }
                "init" => {
                    ensure!(
                        this.state.session_id.is_empty()
                            && v.pointer("/init/model").and_then(Value::as_str)
                                == Some(this.assignment.model.model.as_str())
                            && v.pointer("/init/agent").and_then(Value::as_str) == Some("sitta")
                            && v.pointer("/init/permission_mode").and_then(Value::as_str)
                                == Some(if native_tools {
                                    "always-proceed"
                                } else {
                                    "strict"
                                })
                            && v.pointer("/init/cwd").and_then(Value::as_str)
                                == this.profile.cwd.to_str()
                            && v.pointer("/init/json_schema") == Some(&protocol::schema()),
                        "Gemini did not apply the execution settings"
                    );
                    this.state.session_id = text(&v, "conversation_id")?.into();
                    ensure!(
                        previous
                            .as_ref()
                            .is_none_or(|s| s.session_id == this.state.session_id),
                        "Gemini did not resume the requested conversation"
                    );
                }
                _ => {
                    anyhow::bail!("Model execution was detected before Gemini initialization")
                }
            }
            ensure!(Instant::now() < deadline, "Gemini initialization timed out");
        }
        this.state.isolation_verified = true;
        store.save_provider_state(id, &this.state)?;
        Ok(this)
    }
    fn fail(&mut self, store: &mut Store) -> Result<()> {
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    fn refresh(&mut self, store: &mut Store) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        // A separate admission query cannot invalidate a terminal execution receipt.
        self.state.quota = refresh(store, &self.profile, &self.state.account)?;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
    }
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<u64> {
        ensure!(!input.trim().is_empty(), "The Gemini request is empty");
        ensure!(
            self.continuation.is_none(),
            "Send the Gemini file request result first"
        );
        let prompt = if self.native.is_some() {
            format!(
                "Task workspace: {}\nTask: {input}",
                store
                    .task(store.attempt(self.state.attempt_id)?.task_id)?
                    .workspace
                    .display()
            )
        } else {
            format!("Sitta file tools: {}\nTask: {input}", files::specs())
        };
        self.submit(store, &prompt)
    }
    /// Continue only after the caller has consumed the preceding turn's events.
    /// This is a file-tool response, not an additional orchestration model call.
    pub fn continue_turn(&mut self, store: &mut Store) -> Result<u64> {
        let input = self
            .continuation
            .as_ref()
            .context("There is no file result to send to Gemini")?
            .clone();
        let result = self.submit(store, &input);
        if result.is_ok() {
            self.continuation.take();
        }
        result
    }
    fn submit(&mut self, store: &mut Store, input: &str) -> Result<u64> {
        ensure!(
            !input.trim().is_empty()
                && self.running.is_some()
                && self.state.isolation_verified
                && !self.state.protocol_failed
                && self.state.turn_status != Some(TurnStatus::Running)
                && self.events.is_empty(),
            "Could not start the Gemini turn"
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
        let stop_seen = self.native.as_ref().is_some_and(|n| n.stop_seen);
        if let Some(native) = &mut self.native {
            ensure!(
                self.state.turns_started == 0
                    || self.state.settled_turn == self.state.turn_id
                    || deferred,
                "Confirm that the previous Gemini turn has stopped writing"
            );
            native.clear_turn()?;
        }
        if let Err(error) = self.refresh(store) {
            if let Some(native) = &mut self.native {
                native.stop_seen = stop_seen;
            }
            return Err(error);
        }
        let previous = self.state.clone();
        self.state.turns_started = self
            .state
            .turns_started
            .checked_add(1)
            .context("The Gemini turn counter overflowed")?;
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
            if let Some(native) = &mut self.native {
                native.stop_seen = stop_seen;
            }
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        if result.is_err() && sent {
            self.fail(store)?;
        }
        result?;
        Ok(self.state.turns_started)
    }
    fn emit(&mut self, event: GeminiEvent) -> Result<()> {
        ensure!(
            self.events.len() < 64,
            "Consume the pending Gemini event first"
        );
        self.events.push_back(event);
        Ok(())
    }
    fn stop_for_quota(&mut self, store: &mut Store) -> Result<()> {
        store.request_stop(self.state.attempt_id, Outcome::Fallback)?;
        self.emit(GeminiEvent::Quota(self.state.quota.clone()))
    }
    pub fn next_event(&mut self, store: &mut Store, wait: Duration) -> Result<Option<GeminiEvent>> {
        self.poll_event(store, wait, false).map(|(event, _)| event)
    }
    pub(crate) fn poll_event(
        &mut self,
        store: &mut Store,
        wait: Duration,
        drain: bool,
    ) -> Result<(Option<GeminiEvent>, bool)> {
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
                let fds = self.native.as_mut().map(|n| n.bridge.fds()).unwrap_or(&[]);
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
    fn handle(&mut self, store: &mut Store, v: Value) -> Result<()> {
        match text(&v, "event")? {
            "sitta_account" => {
                let mut account = Some(self.state.account.clone());
                protocol::same_account(&mut account, &v)?;
                return Ok(());
            }
            "step_update" => {
                let step = &v["step_update"];
                ensure!(
                    self.state.turn_status == Some(TurnStatus::Running)
                        && text(step, "conversation_id")? == self.state.session_id,
                    "The Gemini event belongs to another turn"
                );
                if self.native.is_some()
                    && matches!(text(step, "step_type")?, "tool" | "finish" | "subagent")
                {
                    self.native_step(store, step)?;
                    return store.save_provider_state(self.state.attempt_id, &self.state);
                }
                if self.native.is_some()
                    && matches!(
                        step["step_type"].as_str(),
                        Some("checkpoint" | "system_message")
                    )
                {
                    ensure!(
                        step.get("tool_name").is_none()
                            && step.get("tool_info").is_none()
                            && matches!(text(step, "state")?, "ACTIVE" | "DONE"),
                        "Invalid internal Gemini state event"
                    );
                    return Ok(());
                }
                ensure!(
                    step.get("tool_name")
                        .is_none_or(|v| v.as_str() == Some("finish"))
                        && (matches!(
                            text(step, "step_type")?,
                            "user_input" | "agent_response" | "finish"
                        ) || (text(step, "step_type")? == "tool"
                            && step["tool_name"] == "finish"
                            && step
                                .pointer("/tool_info/name")
                                .is_none_or(|v| v.as_str() == Some("finish")))),
                    "Gemini sent an unauthorized step: {} / {}",
                    text(step, "step_type")?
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
                    self.emit(GeminiEvent::Text(delta.into()))?;
                }
                // Text and informational steps do not change durable state.
                return Ok(());
            }
            "result" => self.result(store, &v["result"])?,
            _ => anyhow::bail!("Unverified Gemini event"),
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    fn result(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && text(v, "conversation_id")? == self.state.session_id,
            "The Gemini termination response belongs to another turn"
        );
        let status = text(v, "status")?;
        ensure!(
            matches!(
                status,
                "SUCCESS" | "ERROR" | "CANCELED" | "INTERRUPTED" | "INVALID"
            ),
            "Could not confirm Gemini termination"
        );
        let turns = v["num_turns"]
            .as_u64()
            .context("The cumulative Gemini turn count is missing")?;
        ensure!(
            turns >= self.state.reported_turns
                && (status != "SUCCESS" || turns > self.state.reported_turns),
            "The Gemini termination response was duplicated or regressed"
        );
        self.state.reported_turns = turns;
        for mut content in self.transcript.read(
            &self.profile.root,
            &self.state.session_id,
            self.state.turns_started,
        ) {
            if self.native.is_some() {
                content.turn_id = self.state.turn_id.clone().unwrap();
            }
            self.emit(GeminiEvent::Content(content))?;
        }
        self.state.transcript_step = self.transcript.last_step();
        self.state.last_tool_step = self.native.as_ref().and_then(|s| s.last_started);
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
                self.emit(GeminiEvent::Usage(usage.clone()))?;
                self.state.usage = Some(usage);
                self.state.usage_current = status == "SUCCESS";
            }
        }
        let stopping = store
            .attempt(self.state.attempt_id)?
            .stop_requested
            .is_some();
        self.state.turn_status = Some(
            if stopping || matches!(status, "CANCELED" | "INTERRUPTED") {
                TurnStatus::Interrupted
            } else if status == "SUCCESS" {
                TurnStatus::Completed
            } else {
                TurnStatus::Failed
            },
        );
        self.retire_native_permissions()?;
        let mut summary = String::new();
        if status == "SUCCESS" && !stopping {
            ensure!(
                v.get("json_schema") == Some(&protocol::schema()),
                "The Gemini response schema changed"
            );
            let proposal: protocol::Proposal = serde_json::from_value(
                v.get("structured_output")
                    .context("The Gemini file request is missing")?
                    .clone(),
            )?;
            ensure!(
                proposal.actions.len() <= 16,
                "The Gemini file request batch is too large"
            );
            ensure!(
                !self.state.native_tools || proposal.actions.is_empty(),
                "A native Gemini response contains a proxied file request"
            );
            summary = proposal.summary;
            if !proposal.actions.is_empty() {
                if self.refresh(store).is_err() {
                    self.stop_for_quota(store)?;
                    return self.emit(GeminiEvent::Turn {
                        number: self.state.turns_started,
                        status: TurnStatus::Completed,
                        summary: "File operations stopped because usage discovery or policy validation failed".into(),
                        needs_continuation: false,
                    });
                }
                let mut replies = Vec::new();
                for (index, action) in proposal.actions.into_iter().enumerate() {
                    ensure!(files::known(&action.name), "Unknown Gemini file request");
                    if self
                        .state
                        .quota
                        .authorize(&self.assignment, &self.policy, now()?)
                        .is_err()
                    {
                        self.stop_for_quota(store)?;
                        break;
                    }
                    let args = serde_json::to_value(&action)?;
                    let changed =
                        (action.name == "sitta_write_file").then_some(action.path.as_str());
                    let result =
                        store.provider_file_tool(self.state.attempt_id, changed, |workspace| {
                            files::run(workspace, &action.name, &args)
                        });
                    if result.is_ok() && changed.is_some() {
                        self.emit(GeminiEvent::FileChange {
                            paths: vec![action.path.clone()],
                        })?;
                    }
                    replies.push(match result {
                        Ok(value) => json!({"action":index,"result":value}),
                        Err(error) => {
                            json!({"action":index,"error":error.to_string()})
                        }
                    });
                }
                if store
                    .attempt(self.state.attempt_id)?
                    .stop_requested
                    .is_none()
                {
                    self.continuation = Some(file_results(replies)?);
                    if let Some(progress) = proposal.progress.filter(|s| !s.trim().is_empty()) {
                        self.emit(GeminiEvent::Content(crate::content::ContentEvent::new(
                            format!("{}:{}", self.state.session_id, self.state.turns_started),
                            "progress",
                            crate::content::ContentKind::Commentary,
                            crate::content::ContentOperation::Replace,
                            progress,
                        )))?;
                    }
                }
            }
        }
        self.emit(GeminiEvent::Turn {
            number: self.state.turns_started,
            status: self.state.turn_status.unwrap(),
            summary,
            needs_continuation: self.continuation.is_some(),
        })
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        if self.state.turn_status == Some(TurnStatus::Running) {
            self.running
                .as_mut()
                .context("The Gemini process is missing")?
                .interrupt(store, outcome)?;
        } else {
            store.request_stop(self.state.attempt_id, outcome)?;
        }
        self.continuation.take();
        self.wire.close_input();
        Ok(())
    }
    /// New intent may supersede a file-result submission at a terminal boundary.
    /// Discard only that unsent input; close still verifies isolation and output.
    pub(crate) fn close_without_continuation(&mut self, store: &mut Store) -> Result<StopEvidence> {
        self.discard_continuation()?;
        self.close(store)
    }
    pub(crate) fn discard_continuation(&mut self) -> Result<()> {
        ensure!(
            self.state.turn_status != Some(TurnStatus::Running) && !self.state.protocol_failed,
            "Gemini file exchange has not reached a safe boundary"
        );
        self.continuation.take();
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
        ensure!(
            self.running.is_some()
                && self.state.turn_status != Some(TurnStatus::Running)
                && self.continuation.is_none(),
            "Wait for the Gemini turn and file requests to finish before closing the connection"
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
        let provider = ProviderStop {
            attempt_id: Some(self.state.attempt_id),
            provider_finished: (self.state.turns_started == 0 || self.state.turn_status.is_some())
                && !self.state.protocol_failed,
            external_writers_stopped: self.state.isolation_verified
                && !self.state.protocol_failed
                && (!self.state.native_tools
                    || self.state.turns_started == 0
                    || (self.state.fully_idle && self.state.settled_turn == self.state.turn_id))
                && self.state.deferred_turns.is_empty(),
            detail: "Confirmed restricted Gemini agents, isolation, turn completion and input/output completion".into(),
        };
        if provider.provider_finished
            && provider.external_writers_stopped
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
        self.running
            .take()
            .unwrap()
            .finish_with(store, provider, |store, outcome, evidence| {
                if evidence.confirmed()
                    && outcome == Outcome::Succeeded
                    && self.state.native_tools
                    && self.assignment.writes_workspace
                    && self.state.usage_current
                    && self.state.turn_status == Some(TurnStatus::Completed)
                    && store
                        .attempt(self.state.attempt_id)?
                        .stop_requested
                        .is_none()
                {
                    self.state.session_digest =
                        Some(session::save(store, &self.profile, &self.state)?);
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                }
                Ok(())
            })
    }
    pub fn abort(&mut self, store: &mut Store, outcome: Outcome) -> Result<StopEvidence> {
        self.fail(store)?;
        self.continuation.take();
        let evidence = self
            .running
            .as_mut()
            .context("The Gemini process is missing")?
            .stop(store, outcome, ProviderStop::default())?;
        Ok(evidence)
    }
}
#[cfg(test)]
mod tests;

/// Instructions for the native tools enabled by this adapter.
pub(crate) fn tool_instructions() -> &'static str {
    "Use Antigravity's native file and search tools and run_command within your role and assigned workspace. Use absolute paths and that workspace for command Cwd. Read inherited skills and references at their original paths, including outside the workspace. Sitta authorizes each development tool call. Read-only and review calls may run inspection commands; filesystem writes remain blocked. Keep commands in the foreground and use manage_task to wait for an admitted command's result. When useful, invoke sitta-reader for read-only inspection within your current role, using the inherited model and workspace. Wait for its automatic result; do not poll or message other agents. The helper's findings do not count as another team role's contribution. Record actual checks in your evidence; use a Check action for a separate host-supervised check when useful. External integrations and persistent/background services are not connected."
}
