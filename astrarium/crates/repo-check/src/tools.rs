//! External tool availability checks.

/// Probes whether external executables are available before a stage runs.
pub trait ToolProbe: Send + Sync {
    /// Returns whether `program` is available on `PATH` or as an executable
    /// path.
    fn is_available(&self, program: &str) -> bool;
}

/// Probes tools using [`which::which`].
#[derive(Clone, Copy, Debug, Default)]
pub struct WhichToolProbe;

impl ToolProbe for WhichToolProbe {
    fn is_available(&self, program: &str) -> bool {
        which::which(program).is_ok()
    }
}

/// A deterministic probe that reports every tool as available.
#[derive(Clone, Copy, Debug, Default)]
pub struct AvailableTools;

impl ToolProbe for AvailableTools {
    fn is_available(&self, _program: &str) -> bool {
        true
    }
}

/// A deterministic probe that reports the listed tools as missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissingTools {
    missing: Vec<String>,
}

impl MissingTools {
    /// Creates a probe where `programs` are missing and all other tools are
    /// available.
    #[must_use]
    pub fn missing(programs: &[&str]) -> Self {
        Self {
            missing: programs
                .iter()
                .map(|program| (*program).to_owned())
                .collect(),
        }
    }
}

impl ToolProbe for MissingTools {
    fn is_available(&self, program: &str) -> bool {
        !self.missing.iter().any(|missing| missing == program)
    }
}

#[cfg(test)]
mod tests {
    use super::{MissingTools, ToolProbe, WhichToolProbe};

    #[test]
    fn missing_tools_override_a_permissive_default() {
        let probe = MissingTools::missing(&["helm", "kubeconform"]);
        assert!(!probe.is_available("helm"));
        assert!(!probe.is_available("kubeconform"));
        assert!(probe.is_available("yamllint"));
    }

    #[test]
    fn which_probe_reports_unknown_binaries_missing() {
        assert!(!WhichToolProbe.is_available("repo-check-definitely-missing-binary"));
    }
}
