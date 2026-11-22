//! A usage refusal a provider reported, carried across usage reads. It holds
//! until its spent windows reset so a cached read cannot restart work the
//! provider just refused, unless a read shows a new window below the limit.
use crate::QuotaObservation;

/// The spent windows that keep an earlier refusal, from the earlier read's
/// windows at 100%. `None` means the refusal is over: each spent window reset
/// or this read shows a new window in its place below the limit. A refusal
/// without a spent window gives an empty list; the adapter decides whether its
/// own expiry evidence holds it.
pub(crate) fn held_windows(
    full: &[&QuotaObservation],
    read: &[QuotaObservation],
    now: i64,
) -> Option<Vec<QuotaObservation>> {
    let spent: Vec<_> = full
        .iter()
        .filter(|exhausted| {
            exhausted.resets_ms > now
                && !read.iter().any(|o| {
                    o.bucket == exhausted.bucket
                        && o.resets_ms.abs_diff(exhausted.resets_ms) > 1000
                        && o.used_percent < 100.0
                })
        })
        .map(|o| (*o).clone())
        .collect();
    (full.is_empty() || !spent.is_empty()).then_some(spent)
}

/// Puts the held spent windows into this read. A read that reports the window
/// spent itself is newer and stays. Otherwise this read saw the same window,
/// so the refusal is current as of this read.
pub(crate) fn keep_spent(read: &mut Vec<QuotaObservation>, spent: Vec<QuotaObservation>) {
    for mut exhausted in spent {
        if read
            .iter()
            .any(|o| o.bucket == exhausted.bucket && o.used_percent == 100.0)
        {
            continue;
        }
        if let Some(seen) = read.iter().find(|o| o.bucket == exhausted.bucket) {
            exhausted.observed_ms = seen.observed_ms;
        }
        read.retain(|o| o.bucket != exhausted.bucket);
        read.push(exhausted);
    }
}
