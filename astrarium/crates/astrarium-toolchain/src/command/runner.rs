//! Process execution through the production command runner.

use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::process::Command;
use tracing::{debug, warn};

use super::error::CommandError;
use super::spec::{CommandOutput, CommandSpec};
use crate::redact;

/// An abstraction over process execution, permitting deterministic tests.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    /// Runs a command.
    async fn run(&self, spec: CommandSpec) -> Result<CommandOutput, CommandError>;
}

#[async_trait]
impl<T: CommandRunner + ?Sized> CommandRunner for Arc<T> {
    async fn run(&self, spec: CommandSpec) -> Result<CommandOutput, CommandError> {
        (**self).run(spec).await
    }
}

/// The production command runner.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealCommandRunner;

#[async_trait]
impl CommandRunner for RealCommandRunner {
    async fn run(&self, spec: CommandSpec) -> Result<CommandOutput, CommandError> {
        run_real(spec).await
    }
}

async fn run_real(spec: CommandSpec) -> Result<CommandOutput, CommandError> {
    let command_line = spec.display_command();
    debug!(command = %command_line, "running external command");

    let mut command = Command::new(&spec.program);
    command.args(&spec.args);
    command.kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    command.envs(&spec.env);
    if spec.stdin.is_some() {
        command.stdin(Stdio::piped());
    }
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|source| CommandError::Spawn {
        command: command_line.clone(),
        source,
    })?;

    if let Some(stdin) = &spec.stdin
        && let Some(mut pipe) = child.stdin.take()
    {
        use tokio::io::AsyncWriteExt;
        pipe.write_all(stdin.as_bytes())
            .await
            .map_err(|source| CommandError::Spawn {
                command: command_line.clone(),
                source,
            })?;
        pipe.shutdown().await.ok();
    }

    let wait = child.wait_with_output();
    let output = if let Some(timeout) = spec.timeout {
        match tokio::time::timeout(timeout, wait).await {
            Ok(result) => result.map_err(|source| CommandError::Spawn {
                command: command_line.clone(),
                source,
            })?,
            Err(_) => {
                return Err(CommandError::Timeout {
                    command: command_line,
                    timeout,
                });
            }
        }
    } else {
        wait.await.map_err(|source| CommandError::Spawn {
            command: command_line.clone(),
            source,
        })?
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if !output.status.success() {
        warn!(command = %command_line, status = %output.status, "external command failed");
        return Err(CommandError::Failed {
            command: command_line,
            status: output.status,
            stdout: tail_lines(&redact::text(&stdout), ERROR_OUTPUT_TAIL_LINES),
            stderr: tail_lines(&redact::text(&stderr), ERROR_OUTPUT_TAIL_LINES),
        });
    }

    debug!(command = %command_line, status = %output.status, "external command succeeded");
    Ok(CommandOutput {
        status: output.status,
        stdout,
        stderr,
    })
}

const ERROR_OUTPUT_TAIL_LINES: usize = 40;
const ERROR_OUTPUT_TAIL_BYTES: usize = 16 * 1024;

fn tail_lines(value: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = value.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join("\n");
    truncate_tail_bytes(&joined, ERROR_OUTPUT_TAIL_BYTES)
}

fn truncate_tail_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut start = value.len() - max_bytes;
    while !value.is_char_boundary(start) {
        start += 1;
    }
    value[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{ERROR_OUTPUT_TAIL_BYTES, RealCommandRunner, tail_lines};
    use crate::command::{CommandError, CommandRunner, CommandSpec};

    #[test]
    fn tail_lines_bounds_output() {
        let text = (1..=100)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let tail = tail_lines(&text, 3);
        assert_eq!(tail, "98\n99\n100");
    }

    #[test]
    fn tail_lines_truncates_to_a_utf8_character_boundary() {
        let text = format!("é{}", "a".repeat(ERROR_OUTPUT_TAIL_BYTES - 1));
        assert_eq!(text.len(), ERROR_OUTPUT_TAIL_BYTES + 1);
        let tail = tail_lines(&text, 40);
        assert!(tail.len() <= ERROR_OUTPUT_TAIL_BYTES);
        assert_eq!(tail, "a".repeat(ERROR_OUTPUT_TAIL_BYTES - 1));
    }

    #[test]
    fn tail_lines_bounds_single_long_line_bytes() {
        let text = format!("{}tail", "x".repeat(ERROR_OUTPUT_TAIL_BYTES + 100));
        let tail = tail_lines(&text, 40);
        assert_eq!(tail.len(), ERROR_OUTPUT_TAIL_BYTES);
        assert!(tail.ends_with("tail"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failing_command_captures_stdout_and_stderr_tails() {
        let mut spec = CommandSpec::default();
        spec.program = "sh".to_owned();
        spec.args = vec![
            "-c".to_owned(),
            "printf 'captured stdout\\n'; printf 'captured stderr\\n' >&2; exit 7".to_owned(),
        ];
        spec.timeout = Some(Duration::from_secs(10));
        let error = RealCommandRunner
            .run(spec)
            .await
            .expect_err("failing command");
        let CommandError::Failed {
            command,
            status,
            stdout,
            stderr,
        } = &error
        else {
            panic!("expected command failure, got {error:?}");
        };
        assert!(stdout.contains("captured stdout"));
        assert!(stderr.contains("captured stderr"));
        assert!(!status.success());
        assert_eq!(
            error.to_string(),
            format!("command failed with {status}: {command}\n{stderr}")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failing_command_redacts_url_credentials_in_command_and_output() {
        let mut spec = CommandSpec::default();
        spec.program = "sh".to_owned();
        spec.args = vec![
            "-c".to_owned(),
            "printf 'https://user:hunter2@charts.example.test/charts\\n' >&2; exit 7".to_owned(),
            "sh".to_owned(),
            "https://ci:topsecret@charts.example.test/charts".to_owned(),
        ];
        spec.timeout = Some(Duration::from_secs(10));
        let error = RealCommandRunner
            .run(spec)
            .await
            .expect_err("failing command");
        for rendered in [error.to_string(), format!("{error:?}")] {
            for secret in ["hunter2", "topsecret", "ci:"] {
                assert!(!rendered.contains(secret), "{rendered}");
            }
        }
        let error = error.to_string();
        assert!(
            error.contains("https://charts.example.test/charts"),
            "{error}"
        );
    }
}
