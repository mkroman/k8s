//! Clock-driven deadlines for bounded wait loops.
//!
//! [`Poll`] derives a deadline from the injected [`Clock`] and exposes the two
//! pieces a loop with bespoke state needs: [`Poll::expired`] and [`Poll::sleep`].
//! [`Poll::until`] covers loops that retry one fallible operation until it
//! succeeds or the deadline passes, while [`Poll::until_some`] covers wait
//! loops where `Ok(None)` means not ready yet and errors propagate immediately.

use std::fmt;
use std::time::Duration;

use jiff::Timestamp;

use crate::clock::Clock;

/// A deadline derived from a [`Clock`] and a timeout budget.
///
/// The deadline uses saturating arithmetic, so an absurd timeout becomes
/// [`Timestamp::MAX`] instead of a panic.
#[derive(Clone, Copy)]
pub struct Poll<'clock> {
    clock: &'clock dyn Clock,
    deadline: Timestamp,
}

impl fmt::Debug for Poll<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Poll")
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl<'clock> Poll<'clock> {
    /// Starts a poll whose deadline is `clock.now() + timeout`.
    #[must_use]
    pub fn new(clock: &'clock dyn Clock, timeout: Duration) -> Self {
        Self {
            clock,
            deadline: clock
                .now()
                .saturating_add(timeout)
                .unwrap_or(Timestamp::MAX),
        }
    }

    /// Returns whether the deadline has passed.
    #[must_use]
    pub fn expired(&self) -> bool {
        self.clock.now() >= self.deadline
    }

    /// Sleeps for `interval` on the injected clock.
    pub async fn sleep(&self, interval: Duration) {
        self.clock.sleep(interval).await;
    }

    /// Retries `attempt` every `interval` until it succeeds or the deadline
    /// passes.
    ///
    /// The last error is returned when the deadline passes, so callers can
    /// preserve the most recent failure in their timeout message.
    ///
    /// # Errors
    ///
    /// Returns the last error produced by `attempt` when the deadline passes.
    pub async fn until<T, E>(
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

    /// Retries `attempt` every `interval` until it reports ready with
    /// `Ok(Some(value))` or the deadline passes.
    ///
    /// `Ok(None)` means the condition is not ready yet and is retried after
    /// sleeping `interval`. Unlike [`Poll::until`], errors propagate
    /// immediately without sleeping or retrying. The deadline is checked after
    /// each `Ok(None)` attempt, matching hand-written wait loops.
    ///
    /// # Errors
    ///
    /// Returns the first error produced by `attempt`.
    pub async fn until_some<T, E>(
        &self,
        interval: Duration,
        mut attempt: impl AsyncFnMut() -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        loop {
            match attempt().await {
                Ok(Some(value)) => return Ok(Some(value)),
                Err(error) => return Err(error),
                Ok(None) => {}
            }
            if self.expired() {
                return Ok(None);
            }
            self.sleep(interval).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use crate::BoxFuture;
    use crate::clock::Clock;

    use super::*;

    #[derive(Debug)]
    struct FakeClock {
        state: Mutex<FakeClockState>,
    }

    #[derive(Debug)]
    struct FakeClockState {
        now: Timestamp,
        sleeps: Vec<Duration>,
    }

    impl Default for FakeClock {
        fn default() -> Self {
            Self::new(Timestamp::UNIX_EPOCH)
        }
    }

    impl FakeClock {
        fn new(now: Timestamp) -> Self {
            Self {
                state: Mutex::new(FakeClockState {
                    now,
                    sleeps: Vec::new(),
                }),
            }
        }

        fn sleeps(&self) -> Vec<Duration> {
            self.lock().sleeps.clone()
        }

        fn sleep_count(&self) -> usize {
            self.lock().sleeps.len()
        }

        fn total_slept(&self) -> Duration {
            self.lock()
                .sleeps
                .iter()
                .copied()
                .fold(Duration::ZERO, Duration::saturating_add)
        }

        fn lock(&self) -> MutexGuard<'_, FakeClockState> {
            self.state.lock().expect("clock mutex poisoned")
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Timestamp {
            self.lock().now
        }

        fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()> {
            {
                let mut state = self.lock();
                state.sleeps.push(duration);
                state.now = state.now.saturating_add(duration).unwrap_or(Timestamp::MAX);
            }
            Box::pin(async {})
        }
    }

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

    #[tokio::test]
    async fn until_some_returns_the_first_ready_value_without_sleeping() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(10));
        let mut attempts = 0;

        let result = poll
            .until_some(Duration::from_secs(1), async || {
                attempts += 1;
                Ok::<_, String>(Some(attempts))
            })
            .await
            .expect("ready");

        assert_eq!(result, Some(1));
        assert_eq!(attempts, 1);
        assert_eq!(clock.sleeps(), Vec::<Duration>::new());
    }

    #[tokio::test]
    async fn until_some_returns_none_at_the_deadline() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(5));
        let mut attempts = 0;

        let result = poll
            .until_some::<(), String>(Duration::from_secs(2), async || {
                attempts += 1;
                Ok(None)
            })
            .await
            .expect("timeout");

        assert_eq!(result, None);
        assert_eq!(attempts, 4);
        assert_eq!(clock.sleeps(), vec![Duration::from_secs(2); 3]);
        assert_eq!(clock.total_slept(), Duration::from_secs(6));
    }

    #[tokio::test]
    async fn until_some_propagates_errors_immediately() {
        let clock = FakeClock::default();
        let poll = Poll::new(&clock, Duration::from_secs(10));
        let mut attempts = 0;

        let error = poll
            .until_some::<(), String>(Duration::from_secs(1), async || {
                attempts += 1;
                Err(format!("attempt {attempts}"))
            })
            .await
            .expect_err("error propagates");

        assert_eq!(error, "attempt 1");
        assert_eq!(attempts, 1);
        assert_eq!(clock.sleeps(), Vec::<Duration>::new());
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
