//! Restart policy and backoff arithmetic (pure functions).

use crate::unit::{Backoff, Restart, RestartPolicy};

pub const MAX_DELAY_MS: u64 = 60_000;

pub fn should_restart(policy: RestartPolicy, code: i32) -> bool {
    match policy {
        RestartPolicy::Never => false,
        RestartPolicy::OnFailure => code != 0,
        RestartPolicy::Always => true,
    }
}

/// Delay before restart number `failures` (1-based), or `None` once the
/// restart budget is exhausted.
pub fn next_delay(r: &Restart, failures: u32) -> Option<u64> {
    if failures > r.max {
        return None;
    }
    let d = match r.backoff {
        Backoff::Fixed => r.base_ms,
        Backoff::Exponential => {
            let shift = failures.saturating_sub(1).min(16);
            r.base_ms.saturating_mul(1u64 << shift)
        }
    };
    Some(d.min(MAX_DELAY_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(max: u32, backoff: Backoff) -> Restart {
        Restart { policy: RestartPolicy::OnFailure, max, backoff, base_ms: 100, stable_ms: 1000, ..Restart::default() }
    }

    #[test]
    fn exponential_and_budget() {
        let r = r(3, Backoff::Exponential);
        assert_eq!(next_delay(&r, 1), Some(100));
        assert_eq!(next_delay(&r, 2), Some(200));
        assert_eq!(next_delay(&r, 3), Some(400));
        assert_eq!(next_delay(&r, 4), None);
    }

    #[test]
    fn delay_is_capped() {
        let r = r(100, Backoff::Exponential);
        assert_eq!(next_delay(&r, 50), Some(MAX_DELAY_MS));
    }

    #[test]
    fn policy_table() {
        assert!(!should_restart(RestartPolicy::Never, 1));
        assert!(!should_restart(RestartPolicy::OnFailure, 0));
        assert!(should_restart(RestartPolicy::OnFailure, 2));
        assert!(should_restart(RestartPolicy::Always, 0));
    }
}
