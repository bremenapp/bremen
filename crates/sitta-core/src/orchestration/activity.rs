use super::{Attempt, ModelRequest, ProviderEvent, Status, StopEvidence};

/// Live observations for the application. These borrowed values are not a
/// durable event log and cannot authorize execution or certify task completion.
/// Attempt references identify the admitted assignment; they are not refreshed
/// snapshots of mutable execution state. Observe lifecycle events and evidence.
/// Provider text is rendered by its native message type and phase.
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
    RoleCall {
        parent: &'a Attempt,
        request: &'a ModelRequest,
    },
    Status {
        task_id: i64,
        status: &'a Status,
    },
}
