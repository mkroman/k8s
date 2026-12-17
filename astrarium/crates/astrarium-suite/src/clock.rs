//! Time and sleep abstractions.

use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;

/// A source of time that can be replaced in tests.
#[async_trait]
pub trait Clock: Send + Sync {
    /// Returns the current wall-clock time.
    fn now(&self) -> Timestamp;

    /// Sleeps for the given duration.
    async fn sleep(&self, duration: Duration);
}

/// The production clock backed by the operating system and Tokio.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}
