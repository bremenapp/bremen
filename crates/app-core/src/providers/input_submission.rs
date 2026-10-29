/// A follow-up delivery receipt. Only a verified pre-submission failure can
/// return input to the pending queue; transport ambiguity must remain journaled.
pub(crate) enum InputSubmission {
    Accepted,
    Deferred,
    NotSent(anyhow::Error),
    Uncertain(anyhow::Error),
}
