use super::*;
use crate::{claude::*, codex::*, gemini::*};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
    Gemini,
}
impl Provider {
    pub(super) fn matches(self, model: &ModelId) -> bool {
        let (provider, product) = match self {
            Self::Codex => ("openai", "codex"),
            Self::Claude => ("anthropic", "claude-code"),
            Self::Gemini => ("google", "antigravity-cli"),
        };
        model.provider == provider && model.product == product
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub provider: Provider,
    pub executable: PathBuf,
}
impl Client {
    pub(super) fn discover(&self, store: &mut Store, workspace: &Path) -> Result<Discovery> {
        match self.provider {
            Provider::Codex => {
                CodexDiscovery::read(store, &self.executable, workspace).map(Discovery::Codex)
            }
            Provider::Claude => {
                ClaudeDiscovery::read(store, &self.executable, workspace).map(Discovery::Claude)
            }
            Provider::Gemini => {
                GeminiDiscovery::read(store, &self.executable).map(Discovery::Gemini)
            }
        }
    }
}
pub(super) enum Discovery {
    Codex(CodexDiscovery),
    Claude(ClaudeDiscovery),
    Gemini(GeminiDiscovery),
}
impl Discovery {
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        match self {
            Self::Codex(d) => d.capabilities(),
            Self::Claude(d) => d.capabilities(),
            Self::Gemini(d) => d.capabilities(),
        }
    }
    pub fn observations(&self) -> &[QuotaObservation] {
        match self {
            Self::Codex(d) => &d.quota.observations,
            Self::Claude(d) => &d.quota.observations,
            Self::Gemini(d) => &d.quota.observations,
        }
    }
    pub fn authorize(&self, assignment: &Assignment, policy: &Policy) -> Result<()> {
        let at = now()?;
        match self {
            Self::Codex(d) => d.quota.authorize(assignment, policy, at),
            Self::Claude(d) => d.quota.authorize(assignment, policy, at),
            Self::Gemini(d) => d.quota.authorize(assignment, policy, at),
        }
    }
    pub fn connect(&self, store: &mut Store, id: i64) -> Result<Session> {
        match self {
            Self::Codex(d) => CodexAttempt::connect_native(store, id, d).map(|s| Session::Codex {
                run: Box::new(s),
                answer: None,
                message_superseded: false,
            }),
            Self::Claude(d) => ClaudeAttempt::connect(store, id, d).map(Session::Claude),
            Self::Gemini(d) => GeminiAttempt::connect(store, id, d).map(Session::Gemini),
        }
    }
}
pub(super) enum Session {
    Codex {
        run: Box<CodexAttempt>,
        answer: Option<(CodexApproval, ApprovalDecision)>,
        message_superseded: bool,
    },
    Claude(ClaudeAttempt),
    Gemini(GeminiAttempt),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Terminal {
    Completed,
    Interrupted,
    Failed,
}
impl Session {
    pub fn start(&mut self, store: &mut Store, prompt: &str) -> Result<()> {
        match self {
            Self::Codex { run: s, .. } => {
                s.start_turn(store, prompt)?;
            }
            Self::Claude(s) => {
                s.start_turn(store, prompt)?;
            }
            Self::Gemini(s) => {
                s.start_turn(store, prompt)?;
            }
        }
        Ok(())
    }
    pub fn poll(
        &mut self,
        store: &mut Store,
        wait: Duration,
        attempt: &Attempt,
        host: &mut impl Host,
    ) -> Result<(Option<String>, Option<Terminal>)> {
        macro_rules! terminal {
            ($status:expr, $module:ident) => {
                match $status {
                    $module::TurnStatus::Completed => Some(Terminal::Completed),
                    $module::TurnStatus::Interrupted => Some(Terminal::Interrupted),
                    $module::TurnStatus::Failed => Some(Terminal::Failed),
                    $module::TurnStatus::Running => None,
                }
            };
        }
        match self {
            Self::Codex {
                run: s,
                answer,
                message_superseded,
            } => {
                // An accepted answer waits until already queued provider events
                // have been processed. Drain without waiting, retaining the exact
                // receipt while quota, terminal and cancellation state can change.
                let had_answer = answer.is_some();
                let (event, idle) = s.poll_event(store, wait, had_answer)?;
                if let Some(event) = &event {
                    observe(
                        store,
                        host,
                        Activity::Provider {
                            attempt,
                            event: ProviderEvent::Codex(event),
                        },
                    )?;
                }
                if s.state().turn_status == Some(codex::TurnStatus::Running) {
                    if let Some(request) = s.pending_approval().cloned() {
                        if host.cancelled(Active::Model(attempt.id))?
                            || store.attempt(attempt.id)?.stop_requested.is_some()
                        {
                            *answer = Some((request.clone(), ApprovalDecision::Cancel));
                        } else if store.pending_messages(attempt.task_id)? != 0 {
                            // Supersession stops this turn, but unlike explicit
                            // cancellation may still ask about its prior writers.
                            // A concurrent user cancellation keeps Cancelled's
                            // persisted precedence over this internal stop.
                            s.interrupt(store, Outcome::Fallback)?;
                            *message_superseded = true;
                            *answer = Some((request.clone(), ApprovalDecision::Cancel));
                        } else if answer.is_none() {
                            *answer = host
                                .codex_approval(&request)?
                                .map(|decision| (request.clone(), decision));
                        }
                        if let Some((receipt, decision)) = answer.as_ref() {
                            ensure!(receipt == &request, "pending Codex approval changed");
                            if *decision != ApprovalDecision::Approve || (had_answer && idle) {
                                if let Err(error) = s.answer_approval(store, receipt, *decision) {
                                    if error.is::<PendingUserMessages>() {
                                        // Receipt and submission use separate transactions. New
                                        // intent can win after the inbox check above; cancel this
                                        // exact request and keep observing the terminal turn.
                                        s.interrupt(store, Outcome::Fallback)?;
                                        *message_superseded = true;
                                        s.answer_approval(
                                            store,
                                            receipt,
                                            ApprovalDecision::Cancel,
                                        )?;
                                    } else {
                                        return Err(error);
                                    }
                                }
                                host.codex_approval_resolved(receipt)?;
                                *answer = None;
                            }
                        }
                    }
                }
                match event {
                    Some(CodexEvent::Message {
                        text,
                        complete: true,
                        final_answer: true,
                        ..
                    }) => Ok((Some(text), None)),
                    Some(CodexEvent::Turn { status, .. }) => Ok((None, terminal!(status, codex))),
                    _ => Ok((None, None)),
                }
            }
            Self::Claude(s) => {
                let event = s.next_event(store, wait)?;
                if let Some(event) = &event {
                    observe(
                        store,
                        host,
                        Activity::Provider {
                            attempt,
                            event: ProviderEvent::Claude(event),
                        },
                    )?;
                }
                match event {
                    Some(ClaudeEvent::FinalAnswer { text }) => Ok((Some(text), None)),
                    Some(ClaudeEvent::Turn { status, .. }) => Ok((None, terminal!(status, claude))),
                    _ => Ok((None, None)),
                }
            }
            Self::Gemini(s) => {
                let event = s.next_event(store, wait)?;
                if let Some(event) = &event {
                    observe(
                        store,
                        host,
                        Activity::Provider {
                            attempt,
                            event: ProviderEvent::Gemini(event),
                        },
                    )?;
                }
                match event {
                    Some(GeminiEvent::Turn {
                        needs_continuation: true,
                        ..
                    }) => {
                        s.continue_turn(store)?;
                        Ok((None, None))
                    }
                    Some(GeminiEvent::Turn {
                        status, summary, ..
                    }) => Ok((Some(summary), terminal!(status, gemini))),
                    _ => Ok((None, None)),
                }
            }
        }
    }
    pub fn native(&self) -> bool {
        matches!(self, Self::Codex { run: s, .. } if s.state().native_tools)
    }
    pub fn settled(&self) -> bool {
        matches!(self, Self::Codex { run: s, .. } if s.state().native_tools && !s.state().protocol_failed
            && s.state().turn_id.is_some() && s.state().settled_turn == s.state().turn_id)
    }
    pub fn settle(&mut self, store: &mut Store, host: &mut impl Host) -> Result<()> {
        // Cancellation before another turn does not discard an already confirmed
        // receipt. Final close still checks for late activity and physical cleanup.
        if self.settled() {
            return Ok(());
        }
        if let Self::Codex {
            run: s,
            message_superseded,
            ..
        } = self
        {
            if s.state().native_tools {
                let tools = s.settle_native(store)?;
                let turn = s.state().turn_id.clone().context("missing native turn")?;
                let receipt = if tools.iter().all(|r| {
                    r.status == AgentToolStatus::Declined
                        || !matches!(r.tool, AgentTool::Command { .. })
                }) {
                    AgentStop { attempt_id:s.state().attempt_id, turn_id:turn,
                        external_writers_stopped:true, detail:"only synchronous native file tools or no native tools executed; no commands or external integrations ran".into() }
                } else {
                    let attempt = store.attempt(s.state().attempt_id)?;
                    loop {
                        let cancelled = host.cancelled(Active::Model(attempt.id))?;
                        let stop = store.attempt(attempt.id)?.stop_requested;
                        let superseded = *message_superseded && stop == Some(Outcome::Fallback);
                        if cancelled || (stop.is_some() && !superseded) {
                            s.interrupt(store, stop.unwrap_or(Outcome::Cancelled))?;
                            anyhow::bail!("native cleanup cancelled; external writer termination remains unconfirmed");
                        }
                        if let Some(receipt) = host.agent_stop(&attempt, &turn, &tools)? {
                            break receipt;
                        }
                        std::thread::sleep(POLL);
                    }
                };
                s.confirm_native_stop(store, &receipt)?;
            }
        }
        Ok(())
    }
    pub fn interrupt(&mut self, store: &mut Store) -> Result<()> {
        match self {
            Self::Codex { run: s, .. } => s.interrupt(store, Outcome::Cancelled),
            Self::Claude(s) => s.interrupt(store, Outcome::Cancelled),
            Self::Gemini(s) => s.interrupt(store, Outcome::Cancelled),
        }
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex { run: s, .. } => s.close(store),
            Self::Claude(s) => s.close(store),
            Self::Gemini(s) => s.close(store),
        }
    }
    pub fn close_for_messages(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Gemini(s) => s.close_without_continuation(store),
            _ => self.close(store),
        }
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex { run: s, .. } => s.abort(store, Outcome::Failed),
            Self::Claude(s) => s.abort(store, Outcome::Failed),
            Self::Gemini(s) => s.abort(store, Outcome::Failed),
        }
    }
}
