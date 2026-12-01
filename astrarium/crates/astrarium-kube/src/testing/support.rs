//! Test doubles for the clock and command boundaries used by this crate.
//!
//! [`FakeKubeApi`](super::FakeKubeApi) lives in `fake_kube`; these two fakes
//! mirror the ones in `astrarium-core::testing` because this crate cannot
//! depend on `astrarium-core`, which re-exports it. They are compiled for the
//! crate's unit tests only. The follow-up that moves every fake into
//! `astrarium-test-support` should replace them.

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::Timestamp;

use astrarium_suite::BoxFuture;
use astrarium_suite::clock::Clock;
use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec};

/// A scripted, in-memory command runner that records every [`CommandSpec`].
///
/// Responses are matched by a substring of the command arguments and consumed
/// in the order they were queued. A command with no matching queued response
/// succeeds with empty output.
#[derive(Debug, Default)]
pub(crate) struct FakeCommandRunner {
    state: Mutex<FakeCommandState>,
}

#[derive(Debug, Default)]
struct FakeCommandState {
    calls: Vec<CommandSpec>,
    responses: VecDeque<QueuedResponse>,
}

#[derive(Debug)]
struct QueuedResponse {
    matcher: Option<String>,
    response: String,
}

impl FakeCommandRunner {
    /// Creates a runner with no queued responses.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Queues a successful `stdout` response for the next invocation whose
    /// arguments contain `needle`.
    pub(crate) fn push_output_for(&self, needle: impl Into<String>, stdout: impl Into<String>) {
        self.push(Some(needle.into()), stdout.into());
    }

    /// Returns every recorded invocation in order.
    pub(crate) fn calls(&self) -> Vec<CommandSpec> {
        self.lock().calls.clone()
    }

    fn push(&self, matcher: Option<String>, response: String) {
        self.lock()
            .responses
            .push_back(QueuedResponse { matcher, response });
    }

    fn lock(&self) -> MutexGuard<'_, FakeCommandState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CommandRunner for FakeCommandRunner {
    fn run(&self, spec: CommandSpec) -> BoxFuture<'_, Result<CommandOutput, CommandError>> {
        Box::pin(async move {
            let response = {
                let mut state = self.lock();
                let position = state.responses.iter().position(|queued| {
                    queued.matcher.as_ref().is_none_or(|matcher| {
                        spec.args.iter().any(|argument| argument.contains(matcher))
                    })
                });
                let response = position.and_then(|position| state.responses.remove(position));
                state.calls.push(spec);
                response.map(|queued| queued.response)
            };
            Ok(fake_success(response.unwrap_or_default()))
        })
    }
}

fn fake_success(stdout: String) -> CommandOutput {
    CommandOutput {
        status: ExitStatus::default(),
        stdout,
        stderr: String::new(),
        command: "fake".to_owned(),
    }
}

/// A fixed clock that records every sleep and returns immediately.
///
/// [`Clock::sleep`] advances the fake wall clock by the requested duration
/// before the returned future completes, so deadline loops terminate without
/// real waiting while still observing the same sleeps as the production clock.
#[derive(Debug)]
pub(crate) struct FakeClock {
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
    pub(crate) fn new(now: Timestamp) -> Self {
        Self {
            state: Mutex::new(FakeClockState {
                now,
                sleeps: Vec::new(),
            }),
        }
    }

    /// Returns the number of recorded sleeps.
    pub(crate) fn sleep_count(&self) -> usize {
        self.lock().sleeps.len()
    }

    /// Returns the sum of all recorded sleep durations.
    pub(crate) fn total_slept(&self) -> Duration {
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
