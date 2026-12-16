//! Retry policy for `helm dependency build` and repository registration.

use std::time::Duration;

use astrarium_toolchain::command::CommandError;

/// The default number of `helm dependency build` attempts.
pub(crate) const DEFAULT_DEPENDENCY_ATTEMPTS: u32 = 5;

/// Bounded exponential retry settings for `helm dependency build`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// The total number of attempts, including the first one.
    pub attempts: u32,
    /// The delay before the second attempt.
    pub initial_backoff: Duration,
    /// The upper bound for a single delay.
    pub max_backoff: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: DEFAULT_DEPENDENCY_ATTEMPTS,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(8),
        }
    }
}

impl RetryPolicy {
    /// Creates a retry policy.
    #[must_use]
    pub const fn new(attempts: u32, initial_backoff: Duration, max_backoff: Duration) -> Self {
        Self {
            attempts,
            initial_backoff,
            max_backoff,
        }
    }

    /// Returns the delay before attempt `attempt` (1 is the first attempt).
    #[must_use]
    pub fn backoff(&self, attempt: u32) -> Duration {
        let exponent = attempt.saturating_sub(1).min(16);
        let multiplier = 1_u32 << exponent;
        self.initial_backoff
            .saturating_mul(multiplier)
            .min(self.max_backoff)
    }
}

/// Returns whether a command failure may succeed when retried.
pub(super) const fn is_retryable(error: &CommandError) -> bool {
    matches!(
        error,
        CommandError::Failed { .. } | CommandError::Timeout { .. }
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::RetryPolicy;

    #[test]
    fn retry_backoff_is_bounded() {
        let policy = RetryPolicy::new(5, Duration::from_millis(500), Duration::from_secs(8));
        assert_eq!(policy.backoff(1), Duration::from_millis(500));
        assert_eq!(policy.backoff(2), Duration::from_secs(1));
        assert_eq!(policy.backoff(3), Duration::from_secs(2));
        assert_eq!(policy.backoff(4), Duration::from_secs(4));
        assert_eq!(policy.backoff(5), Duration::from_secs(8));
        assert_eq!(policy.backoff(6), Duration::from_secs(8));
    }
}
