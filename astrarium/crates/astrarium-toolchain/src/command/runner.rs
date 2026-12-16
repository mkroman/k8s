//! Process execution through the production command runner.

use tokio::process::Command;
use tracing::{debug, warn};

use crate::BoxFuture;

use super::error::CommandError;
use super::spec::{CommandOutput, CommandSpec};

/// An abstraction over process execution, permitting deterministic tests.
pub trait CommandRunner: Send + Sync {
    /// Runs a command.
    fn run(&self, spec: CommandSpec) -> BoxFuture<'_, Result<CommandOutput, CommandError>>;
}

impl<T: CommandRunner + ?Sized> CommandRunner for std::sync::Arc<T> {
    fn run(&self, spec: CommandSpec) -> BoxFuture<'_, Result<CommandOutput, CommandError>> {
        (**self).run(spec)
    }
}

/// The production command runner.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealCommandRunner;

impl CommandRunner for RealCommandRunner {
    fn run(&self, spec: CommandSpec) -> BoxFuture<'_, Result<CommandOutput, CommandError>> {
        Box::pin(run_real(spec))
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
        command.stdin(std::process::Stdio::piped());
    }
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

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
    use super::tail_lines;

    #[test]
    fn tail_lines_bounds_output() {
        let text = (1..=100)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let tail = tail_lines(&text, 3);
        assert_eq!(tail, "98\n99\n100");
    }
}
