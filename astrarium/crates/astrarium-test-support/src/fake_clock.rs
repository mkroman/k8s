//! An in-memory clock for deadline-driven tests.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use astrarium_suite::BoxFuture;
use astrarium_suite::clock::Clock;
use jiff::Timestamp;

/// A fixed clock that records every sleep and returns immediately.
///
/// [`Clock::sleep`] advances the fake wall clock by the requested duration
/// before the returned future completes. Deadline loops that compare
/// [`Clock::now`] against a computed deadline therefore terminate without real
/// waiting, while still observing the same number and length of sleeps as the
/// production clock would.
#[derive(Debug)]
pub struct FakeClock {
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
    /// Creates a clock fixed at `now`.
    #[must_use]
    pub const fn new(now: Timestamp) -> Self {
        Self {
            state: Mutex::new(FakeClockState {
                now,
                sleeps: Vec::new(),
            }),
        }
    }

    /// Returns the current fake timestamp.
    #[must_use]
    pub fn current(&self) -> Timestamp {
        self.lock().now
    }

    /// Moves the clock forward by `duration` without recording a sleep.
    pub fn advance(&self, duration: Duration) {
        let mut state = self.lock();
        state.now = state.now.saturating_add(duration).unwrap_or(Timestamp::MAX);
    }

    /// Sets the current fake timestamp.
    pub fn set(&self, now: Timestamp) {
        self.lock().now = now;
    }

    /// Returns every recorded sleep duration in order.
    #[must_use]
    pub fn sleeps(&self) -> Vec<Duration> {
        self.lock().sleeps.clone()
    }

    /// Returns the number of recorded sleeps.
    #[must_use]
    pub fn sleep_count(&self) -> usize {
        self.lock().sleeps.len()
    }

    /// Returns the sum of all recorded sleep durations.
    #[must_use]
    pub fn total_slept(&self) -> Duration {
        self.lock()
            .sleeps
            .iter()
            .copied()
            .fold(Duration::ZERO, Duration::saturating_add)
    }

    fn lock(&self) -> MutexGuard<'_, FakeClockState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.current()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_advance_time_and_are_recorded() {
        let clock = FakeClock::new(Timestamp::UNIX_EPOCH);
        futures::executor::block_on(clock.sleep(Duration::from_secs(3)));
        futures::executor::block_on(clock.sleep(Duration::from_secs(2)));

        assert_eq!(clock.sleep_count(), 2);
        assert_eq!(clock.total_slept(), Duration::from_secs(5));
        assert_eq!(
            clock.current(),
            Timestamp::UNIX_EPOCH
                .checked_add(Duration::from_secs(5))
                .expect("timestamp")
        );
    }

    #[test]
    fn advance_is_not_a_sleep() {
        let clock = FakeClock::default();
        clock.advance(Duration::from_secs(10));
        assert_eq!(clock.current().as_second(), 10);
        assert_eq!(clock.sleeps().len(), 0);
    }
}
