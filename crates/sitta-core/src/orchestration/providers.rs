use super::*;
use crate::{claude::*, codex::*, gemini::*};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug)]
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
            Self::Codex(d) => CodexAttempt::connect(store, id, d).map(Session::Codex),
            Self::Claude(d) => ClaudeAttempt::connect(store, id, d).map(Session::Claude),
            Self::Gemini(d) => GeminiAttempt::connect(store, id, d).map(Session::Gemini),
        }
    }
}
pub(super) enum Session {
    Codex(CodexAttempt),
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
            Self::Codex(s) => {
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
            Self::Codex(s) => match s.next_event(store, wait)? {
                Some(CodexEvent::Message {
                    text,
                    complete: true,
                    final_answer: true,
                    ..
                }) => Ok((Some(text), None)),
                Some(CodexEvent::Turn { status, .. }) => Ok((None, terminal!(status, codex))),
                _ => Ok((None, None)),
            },
            Self::Claude(s) => match s.next_event(store, wait)? {
                Some(ClaudeEvent::FinalAnswer { text }) => Ok((Some(text), None)),
                Some(ClaudeEvent::Turn { status, .. }) => Ok((None, terminal!(status, claude))),
                _ => Ok((None, None)),
            },
            Self::Gemini(s) => match s.next_event(store, wait)? {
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
            },
        }
    }
    pub fn interrupt(&mut self, store: &mut Store) -> Result<()> {
        match self {
            Self::Codex(s) => s.interrupt(store, Outcome::Cancelled),
            Self::Claude(s) => s.interrupt(store, Outcome::Cancelled),
            Self::Gemini(s) => s.interrupt(store, Outcome::Cancelled),
        }
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.close(store),
            Self::Claude(s) => s.close(store),
            Self::Gemini(s) => s.close(store),
        }
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.abort(store, Outcome::Failed),
            Self::Claude(s) => s.abort(store, Outcome::Failed),
            Self::Gemini(s) => s.abort(store, Outcome::Failed),
        }
    }
}
