//! The Lead and roles share the same automatic recovery limits.
use crate::provider_io::test_scaled;
use std::time::Duration;

// Product decision: double delays from one second to thirty. Stop after ten
// minutes without an answer or three resumes without a completed turn.
pub(crate) const FIRST_RETRY_DELAY: Duration = test_scaled(Duration::from_secs(1));
pub(crate) const MAX_RESUMES: u32 = 3;
const OFFLINE_LIMIT: Duration = test_scaled(Duration::from_secs(600));

pub(crate) fn remaining(elapsed: Duration) -> Duration {
    OFFLINE_LIMIT.saturating_sub(elapsed)
}

pub(crate) fn next_delay(delay: Duration) -> Duration {
    (delay * 2).min(test_scaled(Duration::from_secs(30)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_stops_even_when_the_account_never_answers() {
        let delay = (0..20).fold(FIRST_RETRY_DELAY, |delay, _| next_delay(delay));
        assert_eq!(delay, test_scaled(Duration::from_secs(30)));
        assert_eq!(remaining(OFFLINE_LIMIT - delay), delay);
        assert!(remaining(OFFLINE_LIMIT).is_zero());
        assert!(remaining(OFFLINE_LIMIT + delay).is_zero());
    }
}
