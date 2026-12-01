//! Clock-driven deadlines for bounded wait loops.
//!
//! [`Poll`] derives a deadline from the injected [`Clock`] and exposes the two
//! pieces a loop with bespoke state needs: [`Poll::expired`] and [`Poll::sleep`].
//! [`Poll::until`] covers the simpler loops that retry one fallible operation
//! until it succeeds or the deadline passes.

use std::time::Duration;

use jiff::Timestamp;

use crate::clock::Clock;

/// A deadline derived from a [`Clock`] and a timeout budget.
///
/// The deadline uses saturating arithmetic, so an absurd timeout becomes
/// [`Timestamp::MAX`] instead of a panic.
#[derive(Clone, Copy)]
pub(crate) struct Poll<'a> {
    clock: &'a dyn Clock,
    deadline: Timestamp,
}

impl<'a> Poll<'a> {
    /// Starts a poll whose deadline is `clock.now() + timeout`.
    pub(crate) fn new(clock: &'a dyn Clock, timeout: Duration) -> Self {
        Self {
            clock,
            deadline: clock
                .now()
                .saturating_add(timeout)
                .unwrap_or(Timestamp::MAX),
        }
    }

    /// Returns whether the deadline has passed.
    pub(crate) fn expired(&self) -> bool {
        self.clock.now() >= self.deadline
    }

    /// Sleeps for `interval` on the injected clock.
    pub(crate) async fn sleep(&self, interval: Duration) {
        self.clock.sleep(interval).await;
    }

    /// Retries `attempt` every `interval` until it succeeds or the deadline
    /// passes.
    ///
    /// The last error is returned when the deadline passes, so callers can
    /// preserve the most recent failure in their timeout message.
    pub(crate) async fn until<T, E>(
        &self,
        interval: Duration,
        mut attempt: impl AsyncFnMut() -> Result<T, E>,
    ) -> Result<T, E> {
        loop {
            let error = match attempt().await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            if self.expired() {
                return Err(error);
            }
            self.sleep(interval).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeClock;

    #[tokio::test]
    async fn until_stops_on_success() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(10));
        let mut attempts = 0;

        let result = poll
            .until(Duration::from_secs(1), async || {
                attempts += 1;
                if attempts < 3 {
                    Err(format!("attempt {attempts}"))
                } else {
                    Ok(attempts)
                }
            })
            .await;

        assert_eq!(result.ok(), Some(3));
        assert_eq!(attempts, 3);
        assert_eq!(
            clock.sleeps(),
            vec![Duration::from_secs(1), Duration::from_secs(1)]
        );
    }

    #[tokio::test]
    async fn until_retains_the_last_error_on_timeout() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(10));
        let mut attempts = 0;

        let error = poll
            .until::<(), String>(Duration::from_secs(2), async || {
                attempts += 1;
                Err(format!("attempt {attempts}"))
            })
            .await
            .expect_err("timeout");

        assert_eq!(error, "attempt 6");
        assert_eq!(attempts, 6);
        assert_eq!(clock.sleep_count(), 5);
        assert_eq!(clock.total_slept(), Duration::from_secs(10));
    }

    #[test]
    fn deadline_saturates_at_the_timestamp_maximum() {
        let clock = FakeClock::new(Timestamp::MAX);
        let poll = Poll::new(&clock, Duration::from_secs(1));

        assert_eq!(poll.deadline, Timestamp::MAX);
        assert!(poll.expired());
    }

    #[tokio::test]
    async fn expired_tracks_the_injected_clock() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(4));

        assert!(!poll.expired());
        poll.sleep(Duration::from_secs(2)).await;
        assert!(!poll.expired());
        poll.sleep(Duration::from_secs(2)).await;
        assert!(poll.expired());
    }
}
