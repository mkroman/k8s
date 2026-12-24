//! Process execution through the production command runner.

use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::process::Command;
use tracing::{debug, warn};

use super::error::CommandError;
use super::spec::{CommandOutput, CommandSpec};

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
            stdout: tail_lines(&stdout, 40),
            stderr: tail_lines(&stderr, 40),
        });
    }

    debug!(command = %command_line, status = %output.status, "external command succeeded");
    Ok(CommandOutput {
        status: output.status,
        stdout,
        stderr,
    })
}

fn tail_lines(value: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = value.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn tail_lines_bounds_output() {
        let text = (1..=100)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let tail = super::tail_lines(&text, 3);
        assert_eq!(tail, "98\n99\n100");
    }
}
