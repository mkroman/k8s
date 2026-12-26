//! Command specifications, tools and captured output.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::Duration;

use crate::redact;

/// The only external programs Astrarium may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    /// The Helm CLI.
    Helm,
    /// The Kustomize CLI.
    Kustomize,
    /// The kind CLI.
    Kind,
}

impl Tool {
    /// Returns the default executable name.
    #[must_use]
    pub const fn default_program(self) -> &'static str {
        match self {
            Self::Helm => "helm",
            Self::Kustomize => "kustomize",
            Self::Kind => "kind",
        }
    }

    /// Returns a stable lowercase label for telemetry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.default_program()
    }
}

/// A fully described external command.
#[derive(Clone, Default)]
pub struct CommandSpec {
    /// The tool being invoked, when the spec was built for one.
    tool: Option<Tool>,
    /// The executable path or name. Defaults to the tool's program name.
    pub program: String,
    /// Arguments, passed without shell interpolation.
    pub args: Vec<String>,
    /// The working directory.
    pub cwd: Option<PathBuf>,
    /// Additional environment variables.
    pub env: BTreeMap<String, String>,
    /// An optional timeout.
    pub timeout: Option<Duration>,
    /// Optional standard input.
    pub stdin: Option<String>,
}

impl fmt::Debug for CommandSpec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CommandSpec")
            .field("tool", &self.tool)
            .field("program", &self.program)
            .field("args", &self.display_arguments())
            .field("cwd", &self.cwd)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("timeout", &self.timeout)
            .field("stdin", &self.stdin.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl CommandSpec {
    /// Creates a command for a tool with the tool's default executable.
    #[must_use]
    pub fn new(tool: Tool) -> Self {
        Self {
            tool: Some(tool),
            program: tool.default_program().to_owned(),
            ..Self::default()
        }
    }

    /// Creates a command for a tool using an explicit executable path.
    #[must_use]
    pub fn with_program(tool: Tool, program: impl Into<String>) -> Self {
        let program: String = program.into();
        Self {
            tool: Some(tool),
            program,
            ..Self::default()
        }
    }

    /// Returns the tool this command targets, when the spec names one.
    ///
    /// [`CommandSpec::new`] and [`CommandSpec::with_program`] always set the
    /// tool; a default-constructed spec has none.
    #[must_use]
    pub const fn tool(&self) -> Option<Tool> {
        self.tool
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, argument: impl Into<String>) -> Self {
        let argument: String = argument.into();
        self.args.push(argument);
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(arguments.into_iter().map(Into::into));
        self
    }

    /// Sets the working directory.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        let cwd: PathBuf = cwd.into();
        self.cwd = Some(cwd);
        self
    }

    /// Adds an environment variable.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let key: String = key.into();
        let value: String = value.into();
        self.env.insert(key, value);
        self
    }

    /// Sets a timeout.
    #[must_use]
    pub const fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets standard input.
    #[must_use]
    pub fn stdin(mut self, stdin: impl Into<String>) -> Self {
        let stdin: String = stdin.into();
        self.stdin = Some(stdin);
        self
    }

    /// Returns a redacted, human-readable command line for logs.
    ///
    /// Helm and kind accept credentials or kubeconfig paths on the command
    /// line, both as separate arguments and as inline `--flag=value` forms.
    /// Values that look like secrets are replaced.
    #[must_use]
    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            return self.program.clone();
        }
        format!("{} {}", self.program, self.display_arguments())
    }

    fn display_arguments(&self) -> String {
        let mut rendered = String::new();
        let mut next_redaction: Option<&str> = None;
        for (index, argument) in self.args.iter().enumerate() {
            if index > 0 {
                rendered.push(' ');
            }
            if let Some(placeholder) = next_redaction.take() {
                rendered.push_str(placeholder);
                continue;
            }

            if argument.starts_with('-') {
                if let Some((flag, value)) = argument.split_once('=') {
                    rendered.push_str(flag);
                    rendered.push('=');
                    if redact::is_kubeconfig(argument) {
                        rendered.push_str("<kubeconfig>");
                    } else if redact::key_is_sensitive(argument) {
                        rendered.push_str("<redacted>");
                    } else {
                        rendered.push_str(&redact::argument(value));
                    }
                } else {
                    rendered.push_str(argument);
                    if redact::is_kubeconfig(argument) {
                        next_redaction = Some("<kubeconfig>");
                    } else if redact::key_is_sensitive(argument) {
                        next_redaction = Some("<redacted>");
                    }
                }
            } else {
                rendered.push_str(&redact::argument(argument));
            }
        }
        rendered
    }
}

/// The captured result of a successful process invocation.
#[derive(Clone, Debug)]
pub struct CommandOutput {
    /// The process exit status.
    pub status: ExitStatus,
    /// UTF-8 lossy standard output.
    pub stdout: String,
    /// UTF-8 lossy standard error.
    pub stderr: String,
}

impl CommandOutput {
    /// Returns true when the process exited successfully.
    #[must_use]
    pub fn success(&self) -> bool {
        self.status.success()
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandSpec, Tool};

    #[test]
    fn tool_supplies_the_default_program() {
        for (tool, program) in [
            (Tool::Helm, "helm"),
            (Tool::Kustomize, "kustomize"),
            (Tool::Kind, "kind"),
        ] {
            let spec = CommandSpec::new(tool);
            assert_eq!(spec.tool(), Some(tool));
            assert_eq!(spec.program, program);
            assert_eq!(tool.default_program(), program);
            assert_eq!(tool.as_str(), program);
        }
    }

    #[test]
    fn configured_program_keeps_the_tool() {
        let spec = CommandSpec::with_program(Tool::Helm, "/usr/local/bin/helm")
            .arg("version")
            .arg("--password")
            .arg("hunter2");
        assert_eq!(spec.tool(), Some(Tool::Helm));
        assert_eq!(spec.program, "/usr/local/bin/helm");

        let display = spec.display_command();
        assert!(display.starts_with("/usr/local/bin/helm version"));
        assert!(!display.contains("hunter2"));
    }

    #[test]
    fn default_spec_has_no_tool() {
        assert_eq!(CommandSpec::default().tool(), None);
    }

    #[test]
    fn display_command_redacts_secrets() {
        let spec = CommandSpec::new(Tool::Helm)
            .args(["--kubeconfig", "/tmp/config", "--password", "hunter2"])
            .arg("--set")
            .arg("apiToken=abc");
        let display = spec.display_command();
        assert!(display.contains("<kubeconfig>"));
        assert!(!display.contains("hunter2"));
        assert!(!display.contains("abc"));
    }

    #[test]
    fn display_command_redacts_inline_kubeconfig() {
        let spec = CommandSpec::new(Tool::Helm).arg("--kubeconfig=/tmp/secret");
        let display = spec.display_command();
        assert_eq!(display, "helm --kubeconfig=<kubeconfig>");
        assert!(!display.contains("/tmp/secret"));
    }

    #[test]
    fn display_command_redacts_inline_password() {
        let spec = CommandSpec::new(Tool::Helm).arg("--password=hunter2");
        let display = spec.display_command();
        assert_eq!(display, "helm --password=<redacted>");
        assert!(!display.contains("hunter2"));
    }

    #[test]
    fn display_command_redacts_inline_repeated_equals_secret() {
        let spec = CommandSpec::new(Tool::Helm).arg("--set=apiToken=abc");
        let display = spec.display_command();
        assert_eq!(display, "helm --set=<redacted>");
        assert!(!display.contains("abc"));
    }

    #[test]
    fn display_command_inline_flag_does_not_redact_following_argument() {
        let spec = CommandSpec::new(Tool::Helm).args(["--password=hunter2", "following"]);
        let display = spec.display_command();
        assert_eq!(display, "helm --password=<redacted> following");
        assert!(!display.contains("hunter2"));
    }

    #[test]
    fn display_command_keeps_non_sensitive_inline_argument() {
        let spec = CommandSpec::new(Tool::Helm).arg("--values=foo=bar");
        assert_eq!(spec.display_command(), "helm --values=foo=bar");
    }

    #[test]
    fn display_and_debug_redact_url_credentials() {
        let spec = CommandSpec::new(Tool::Helm)
            .args([
                "repo",
                "add",
                "private",
                "https://ci:hunter2@charts.example.test/team/charts",
            ])
            .arg("--repository-config=https://user:pass@other.example.test/config");
        let display = spec.display_command();
        assert_eq!(
            display,
            "helm repo add private https://charts.example.test/team/charts --repository-config=https://other.example.test/config"
        );
        for rendered in [display, format!("{spec:?}")] {
            for secret in ["ci:", "hunter2", "user:pass"] {
                assert!(!rendered.contains(secret), "{rendered}");
            }
        }
    }
}
