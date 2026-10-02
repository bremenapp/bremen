use super::*;

/// Live observations for the application. These borrowed values are not a
/// durable event log and cannot authorize execution or certify task completion.
/// Attempt references identify the admitted assignment; they are not refreshed
/// snapshots of mutable execution state. Observe lifecycle events and evidence.
/// Provider text may include partial control JSON; render by message type and
/// phase instead of treating every text fragment as a user-facing answer.
#[derive(Debug)]
pub enum Activity<'a> {
    Preparing {
        task_id: i64,
        request: &'a ModelRequest,
    },
    Assigned(&'a Attempt),
    Provider {
        attempt: &'a Attempt,
        event: ProviderEvent<'a>,
    },
    Settling(&'a Attempt),
    Stopped {
        attempt: &'a Attempt,
        evidence: &'a StopEvidence,
    },
    /// Emitted only after the decision's state transaction commits.
    Decision {
        task_id: i64,
        attempt_id: i64,
        action: &'a Action,
        continuing: bool,
    },
    CheckStarted(&'a CommandRun),
    CheckFinished(&'a CommandRun),
    Status {
        task_id: i64,
        status: &'a Status,
    },
}

/// Preserve provider identities and text/terminal distinctions at the transport
/// boundary. A UI can map these into shared presentation cards without losing
/// provider-specific fields or confusing a text delta with a final decision.
#[derive(Debug)]
pub enum ProviderEvent<'a> {
    Codex(&'a crate::codex::CodexEvent),
    Claude(&'a crate::claude::ClaudeEvent),
    Gemini(&'a crate::gemini::GeminiEvent),
}
