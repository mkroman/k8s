//! Validation findings and aggregate reports.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// One validation problem.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    /// The validation stage that produced the finding.
    pub stage: &'static str,
    /// The chart, application, profile or check the finding belongs to.
    pub subject: Option<String>,
    /// A repository or filesystem path with additional context.
    pub path: Option<PathBuf>,
    /// The human-readable problem description.
    pub message: String,
}

impl Finding {
    /// Creates a finding for `stage` with `message`.
    #[must_use]
    pub fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            stage,
            subject: None,
            path: None,
            message: message.into(),
        }
    }

    /// Attaches a subject such as an application and profile name.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Attaches a path for file context.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// The aggregated outcome of one or more validation stages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Every finding collected so far.
    pub findings: Vec<Finding>,
    /// The number of planned or attempted validation targets.
    ///
    /// Early input failures still count their planned targets, catalogue and
    /// filter validation findings count as checks, and missing-tool preflight
    /// intentionally leaves this at zero when a stage skips its target loop.
    pub checks: usize,
}

impl Report {
    /// Creates an empty report.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one finding.
    pub fn add(&mut self, finding: Finding) {
        self.findings.push(finding);
    }

    /// Merges another report into this one.
    pub fn merge(&mut self, other: Self) {
        self.checks += other.checks;
        self.findings.extend(other.findings);
    }

    /// Returns whether any findings were collected.
    #[must_use]
    pub const fn has_findings(&self) -> bool {
        !self.findings.is_empty()
    }

    /// Returns the process exit code for this report.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        if self.findings.is_empty() { 0 } else { 1 }
    }

    /// Sorts findings deterministically by stage, subject, path and message.
    pub fn sort_findings(&mut self) {
        self.findings.sort();
    }
}

impl fmt::Display for Report {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.findings.is_empty() {
            return writeln!(formatter, "No issues found.");
        }
        let mut sorted = self.findings.clone();
        sorted.sort();
        let mut stages: BTreeMap<&str, Vec<&Finding>> = BTreeMap::new();
        for finding in &sorted {
            stages.entry(finding.stage).or_default().push(finding);
        }
        writeln!(formatter, "Findings ({}):", sorted.len())?;
        for (stage, findings) in stages {
            writeln!(formatter)?;
            writeln!(formatter, "{stage} ({}):", findings.len())?;
            for finding in findings {
                let subject = finding.subject.as_deref().unwrap_or("check");
                writeln!(formatter, "  - {subject}")?;
                if let Some(path) = &finding.path {
                    writeln!(formatter, "    path: {}", path.display())?;
                }
                for line in finding.message.lines() {
                    writeln!(formatter, "    {line}")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Finding, Report};

    #[test]
    fn report_aggregates_checks_findings_and_exit_codes() {
        let mut report = Report::new();
        assert_eq!(report.exit_code(), 0);
        assert!(!report.has_findings());

        let mut other = Report::new();
        other.checks = 3;
        other.add(Finding::new("helm", "template failed").with_subject("app demo (prod)"));
        report.checks = 2;
        report.merge(other);
        assert_eq!(report.checks, 5);
        assert_eq!(report.findings.len(), 1);
        assert!(report.has_findings());
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn display_groups_findings_by_stage_with_path_context() {
        let mut report = Report::new();
        report.add(
            Finding::new("helm", "second line\nfirst detail")
                .with_subject("chart demo (default)")
                .with_path(PathBuf::from("demo/Chart.yaml")),
        );
        report.add(
            Finding::new("yaml", "syntax error")
                .with_subject("yamllint")
                .with_path(PathBuf::from("broken.yaml")),
        );
        report.add(Finding::new("helm", "another problem"));
        report.sort_findings();
        let rendered = report.to_string();
        assert!(rendered.starts_with("Findings (3):"));
        let helm = rendered.find("helm (2):").expect("helm group");
        let yaml = rendered.find("yaml (1):").expect("yaml group");
        assert!(helm < yaml);
        assert!(rendered.contains("path: demo/Chart.yaml"));
        assert!(rendered.contains("path: broken.yaml"));
        assert!(rendered.contains("    second line\n    first detail"));
    }
}
