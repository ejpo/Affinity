//! The limit on putting a rule back after something else changes a
//! process. Shared by the helper (system rules) and the app (user rules), so
//! both give up the same way instead of fighting another tool forever.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// A process may drift from its rule this many times within `WINDOW` and be
/// corrected; one more and the rule stops being re-applied to it.
pub const LIMIT: usize = 5;
pub const WINDOW: Duration = Duration::from_secs(60);

/// When one process last drifted from its rule.
#[derive(Clone, Debug, Default)]
pub struct DriftLog(VecDeque<Instant>);

impl DriftLog {
    /// Record a drift at `now`. True once there have been more than `LIMIT`
    /// within `WINDOW`.
    pub fn too_many(&mut self, now: Instant) -> bool {
        self.0.push_back(now);
        while self.0.front().is_some_and(|t| now.duration_since(*t) > WINDOW) {
            self.0.pop_front();
        }
        self.0.len() > LIMIT
    }
}

/// What a log line says when the limit is reached.
pub fn gave_up(how: &str) -> String {
    format!("something else keeps changing it ({how}, more than {LIMIT} times in a minute); stopped re-applying")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_up_after_too_many_drifts_in_a_minute() {
        let start = Instant::now();
        let mut log = DriftLog::default();
        for i in 0..LIMIT as u64 {
            assert!(!log.too_many(start + Duration::from_secs(i)), "drift {i}");
        }
        assert!(log.too_many(start + Duration::from_secs(10)));

        // Spread out over more than a minute, any number is fine.
        let mut log = DriftLog::default();
        for i in 0..20u64 {
            assert!(!log.too_many(start + Duration::from_secs(i * 15)), "drift {i}");
        }
    }
}
