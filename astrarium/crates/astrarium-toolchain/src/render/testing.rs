//! Test doubles shared by the render modules.
//!
//! [`FakeCommandRunner`] and [`transient_error`] duplicate the fakes in
//! `astrarium-core/src/testing.rs`. This crate cannot depend on
//! `astrarium-core`, which re-exports these modules and owns the
//! `astrarium-test-support` entry point, so the small runner is copied here for
//! the render tests. The duplicate is temporary: the follow-up that moves every
//! fake into `astrarium-test-support` should replace it.
//!
//! The request and version helpers stay here because they are specific to the
//! render tests.

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use astrarium_suite::types::ChartVersion;

use crate::BoxFuture;
use crate::command::{CommandError, CommandOutput, CommandRunner, CommandSpec};

/// A scripted, in-memory command runner that records every [`CommandSpec`].
///
/// Responses are matched by a substring of the command arguments and consumed
/// in the order they were queued. A command with no matching queued response
/// succeeds with empty output, which keeps fixtures that only care about the
/// recorded invocations short.
#[derive(Debug, Default)]
pub struct FakeCommandRunner {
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
    response: FakeResponse,
}

#[derive(Debug)]
enum FakeResponse {
    Output(String),
    Error(CommandError),
}

impl FakeCommandRunner {
    /// Creates a runner with no queued responses.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a successful `stdout` response for the next invocation whose
    /// arguments contain `needle`.
    pub fn push_output_for(&self, needle: impl Into<String>, stdout: impl Into<String>) {
        self.push(Some(needle.into()), FakeResponse::Output(stdout.into()));
    }

    /// Queues an error for the next invocation whose arguments contain
    /// `needle`.
    pub fn push_error_for(&self, needle: impl Into<String>, error: CommandError) {
        self.push(Some(needle.into()), FakeResponse::Error(error));
    }

    /// Returns every recorded invocation in order.
    #[must_use]
    pub fn calls(&self) -> Vec<CommandSpec> {
        self.lock().calls.clone()
    }

    /// Counts recorded invocations whose arguments contain `needle`.
    #[must_use]
    pub fn count_calls_containing(&self, needle: &str) -> usize {
        self.lock()
            .calls
            .iter()
            .filter(|call| call.args.iter().any(|argument| argument.contains(needle)))
            .count()
    }

    fn push(&self, matcher: Option<String>, response: FakeResponse) {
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
            match response {
                Some(FakeResponse::Output(stdout)) => Ok(fake_success(stdout)),
                Some(FakeResponse::Error(error)) => Err(error),
                None => Ok(fake_success(String::new())),
            }
        })
    }
}

/// Returns a retryable command error suitable for retry tests.
#[must_use]
pub fn transient_error() -> CommandError {
    CommandError::Timeout {
        command: "fake command".to_owned(),
        timeout: Duration::from_secs(1),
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

/// Returns a render request for a fixture app.
#[must_use]
pub fn request(
    app: &str,
    source: &std::path::Path,
    output: &std::path::Path,
) -> crate::render::RenderRequest {
    use astrarium_suite::manifest::RendererKind;
    use astrarium_suite::types::{AppName, NamespaceName};

    crate::render::RenderRequest {
        app: AppName::new(app).expect("app name"),
        source: source.to_path_buf(),
        renderer: RendererKind::Helm,
        common_values: None,
        values_files: Vec::new(),
        inline_values: serde_json::Value::Object(serde_json::Map::new()),
        output_dir: output.to_path_buf(),
        chart_version: None,
        release_name: app.to_owned(),
        namespace: NamespaceName::new("default").expect("namespace"),
        dry_run: true,
        helm_program: "helm".to_owned(),
        kustomize_program: "kustomize".to_owned(),
        kustomize_args: Vec::new(),
        repositories: Vec::new(),
        timeout: Duration::from_secs(30),
    }
}

/// Parses a chart version in tests without repeating the error handling.
#[must_use]
pub fn version(value: &str) -> ChartVersion {
    value.parse().expect("chart version")
}
