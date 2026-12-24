//! Failures from spawning or running external commands.

use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use thiserror::Error;

/// An error while spawning, timing out or running an external command.
#[derive(Debug, Error)]
#[must_use]
pub enum CommandError {
    /// The executable could not be spawned.
    #[error("could not start {command}: {source}")]
    Spawn {
        /// The redacted command line.
        command: String,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The command exceeded its timeout.
    #[error("command timed out after {timeout:?}: {command}")]
    Timeout {
        /// The redacted command line.
        command: String,
        /// The configured timeout.
        timeout: Duration,
    },
    /// The command exited with a non-zero status.
    #[error("command failed with {status}: {command}\n{stderr}")]
    Failed {
        /// The redacted command line.
        command: String,
        /// The exit status.
        status: ExitStatus,
        /// A bounded stdout tail.
        stdout: String,
        /// A bounded stderr tail.
        stderr: String,
    },
}
