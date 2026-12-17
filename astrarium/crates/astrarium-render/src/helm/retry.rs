//! Retry policy for `helm dependency build` and repository registration.

use std::time::Duration;

use tracing::warn;

use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec};

use crate::error::RenderError;

/// The default number of Helm command attempts.
pub(crate) const DEFAULT_DEPENDENCY_ATTEMPTS: u32 = 5;

/// Bounded exponential retry settings for Helm command execution.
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

    /// Runs a Helm command, retrying transient failures according to this policy.
    pub(super) async fn run(
        &self,
        runner: &dyn CommandRunner,
        command: CommandSpec,
    ) -> Result<CommandOutput, RenderError> {
        let attempts = self.attempts.max(1);
        let mut attempt = 1;
        loop {
            match runner.run(command.clone()).await {
                Ok(output) => return Ok(output),
                Err(error) if attempt < attempts && is_retryable(&error) => {
                    let delay = self.backoff(attempt);
                    warn!(
                        attempt,
                        attempts,
                        delay = ?delay,
                        %error,
                        "Helm command failed; retrying"
                    );
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err(error) => return Err(RenderError::Command(error)),
            }
        }
    }
}

/// Returns whether a command failure may succeed when retried.
#[must_use]
pub(super) const fn is_retryable(error: &CommandError) -> bool {
    matches!(
        error,
        CommandError::Failed { .. } | CommandError::Timeout { .. }
    )
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Duration;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::{CommandError, CommandSpec, Tool};

    use crate::error::RenderError;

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

    #[tokio::test]
    async fn retries_transient_errors_then_succeeds() {
        let runner = FakeCommandRunner::new();
        runner.push_error_for("dependency", astrarium_test_support::transient_error());
        runner.push_output_for("dependency", "built");
        let policy = RetryPolicy::new(3, Duration::ZERO, Duration::ZERO);

        let output = policy
            .run(&runner, CommandSpec::new(Tool::Helm).arg("dependency"))
            .await
            .expect("retried output");
        assert_eq!(output.stdout, "built");
        assert_eq!(runner.call_count(), 2);
    }

    #[tokio::test]
    async fn stops_after_attempts_and_maps_the_last_error() {
        let runner = FakeCommandRunner::new();
        runner.push_error_for(
            "dependency",
            CommandError::Timeout {
                command: "attempt one".to_owned(),
                timeout: Duration::from_secs(1),
            },
        );
        runner.push_error_for(
            "dependency",
            CommandError::Timeout {
                command: "attempt two".to_owned(),
                timeout: Duration::from_secs(2),
            },
        );
        runner.push_error_for(
            "dependency",
            CommandError::Timeout {
                command: "final attempt".to_owned(),
                timeout: Duration::from_secs(99),
            },
        );
        let policy = RetryPolicy::new(3, Duration::ZERO, Duration::ZERO);

        let error = policy
            .run(&runner, CommandSpec::new(Tool::Helm).arg("dependency"))
            .await
            .expect_err("retry exhaustion");
        let RenderError::Command(CommandError::Timeout { command, timeout }) = error else {
            panic!("expected final timeout error");
        };
        assert_eq!(command, "final attempt");
        assert_eq!(timeout, Duration::from_secs(99));
        assert_eq!(runner.call_count(), 3);
    }

    #[tokio::test]
    async fn returns_immediately_for_non_retryable_errors() {
        let runner = FakeCommandRunner::new();
        runner.push_error_for(
            "dependency",
            CommandError::Spawn {
                command: "helm dependency build".to_owned(),
                source: io::Error::new(io::ErrorKind::NotFound, "helm missing"),
            },
        );
        let policy = RetryPolicy::new(5, Duration::ZERO, Duration::ZERO);

        let error = policy
            .run(&runner, CommandSpec::new(Tool::Helm).arg("dependency"))
            .await
            .expect_err("spawn failure");
        let RenderError::Command(CommandError::Spawn { command, source }) = error else {
            panic!("expected spawn error");
        };
        assert_eq!(command, "helm dependency build");
        assert_eq!(source.kind(), io::ErrorKind::NotFound);
        assert_eq!(runner.call_count(), 1);
    }
}
