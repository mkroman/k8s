//! Human-readable change-scope output.

use std::fmt::Write as _;

use astrarium_selection::changes::ChangeReport;

/// Renders a change report as a concise human-readable summary.
#[must_use]
pub(super) fn summary(report: &ChangeReport) -> String {
    let mut output = String::new();
    output.push_str("Astrarium changes\n");
    let _ = writeln!(output, "  scope: {}", report.scope);
    match &report.base {
        Some(base) => {
            let _ = writeln!(output, "  base: {base}");
        }
        None => output.push_str("  base: unknown\n"),
    }
    match &report.head {
        Some(head) => {
            let _ = writeln!(output, "  head: {head}");
        }
        None => output.push_str("  head: unknown\n"),
    }
    let _ = writeln!(output, "  decision: {}", report.decision.as_str());
    if report.targets.is_empty() {
        output.push_str("  targets: none\n");
    } else {
        let targets = report
            .targets
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(output, "  targets: {targets}");
    }
    if report.uncertain {
        output.push_str("  uncertain: true\n");
    }
    if report.reasons.is_empty() {
        output.push_str("  reasons: none\n");
    } else {
        output.push_str("  reasons:\n");
        for reason in &report.reasons {
            let _ = writeln!(output, "    {reason}");
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use astrarium_selection::changes::{
        ChangeReport, Decision, REPORT_SCHEMA_VERSION, Reason, ScopeName,
    };
    use astrarium_suite::Revision;

    use super::summary;

    #[test]
    fn summary_mentions_targets_and_reasons() {
        let report = ChangeReport {
            schema_version: REPORT_SCHEMA_VERSION,
            scope: ScopeName::new("helm").expect("scope"),
            base: Some(Revision::new("abc").expect("revision")),
            head: Some(Revision::new("def").expect("revision")),
            decision: Decision::Run,
            targets: vec!["grafana".parse().expect("target")],
            uncertain: false,
            reasons: vec![Reason::All],
        };
        let text = summary(&report);
        assert!(text.contains("scope: helm"));
        assert!(text.contains("decision: run"));
        assert!(text.contains("targets: grafana"));
        assert!(text.contains("all"));
    }
}
