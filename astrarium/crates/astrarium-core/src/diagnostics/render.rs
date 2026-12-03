//! Markdown rendering for diagnostics summaries.

use astrarium_toolchain::redact;

use super::model::DiagnosticsReport;
use astrarium_suite::types::AppName;

impl DiagnosticsReport {
    /// Renders a Markdown summary suitable for `$GITHUB_STEP_SUMMARY`.
    #[must_use]
    pub fn summary_markdown(&self) -> String {
        let mut output = String::new();
        output.push_str("# Astrarium diagnostics\n\n");
        output.push_str(&format!("- Run: `{}`\n", self.run_id));
        output.push_str(&format!("- Generated: {}\n", self.generated_at));
        output.push_str(&format!("- Result: {}\n\n", redact::text(&self.summary)));

        for app in &self.apps {
            output.push_str(&format!(
                "## {} — {}\n\n",
                app.app.as_ref().map_or("<unknown>", AppName::as_str),
                redact::text(app.result.as_str())
            ));
            if let Some(message) = &app.message {
                output.push_str(&format!("{}\n\n", redact::text(message)));
            }
            output.push_str("| field | value |\n|---|---|\n");
            table_row(
                &mut output,
                "namespace",
                app.namespace.as_deref().unwrap_or("-"),
            );
            table_row(&mut output, "phase", &app.phase);
            table_row(&mut output, "health", app.health.as_deref().unwrap_or("-"));
            table_row(&mut output, "sync", app.sync.as_deref().unwrap_or("-"));
            table_row(
                &mut output,
                "operation",
                app.operation.as_deref().unwrap_or("-"),
            );
            table_row(
                &mut output,
                "revision",
                app.revision.as_deref().unwrap_or("-"),
            );
            output.push('\n');

            if let Some(message) = &app.health_message {
                output.push_str(&format!("Health message: {}\n\n", redact::text(message)));
            }
            if let Some(message) = &app.operation_message {
                output.push_str(&format!("Operation message: {}\n\n", redact::text(message)));
            }

            if !app.resources.is_empty() {
                output.push_str("### Resources\n\n");
                for resource in &app.resources {
                    output.push_str(&format!(
                        "- `{} {} {}/{}`: {}\n",
                        resource.api_version,
                        resource.kind,
                        resource.namespace.as_deref().unwrap_or("-"),
                        resource.name,
                        redact::text(&resource.message)
                    ));
                }
                output.push('\n');
            }

            if !app.pods.is_empty() {
                output.push_str("### Pods\n\n");
                for pod in &app.pods {
                    output.push_str(&format!(
                        "- `{}/{}` phase={} node={} restarts={}\n",
                        pod.namespace,
                        pod.name,
                        pod.phase.as_deref().unwrap_or("-"),
                        pod.node.as_deref().unwrap_or("-"),
                        pod.restarts
                    ));
                    for container in &pod.containers {
                        output.push_str(&format!(
                            "  - `{}` ready={} restarts={} state={} reason={} exit={} previous_exit={}\n",
                            container.name,
                            container.ready,
                            container.restart_count,
                            container.state.as_deref().unwrap_or("-"),
                            container.reason.as_deref().unwrap_or("-"),
                            container.exit_code.map_or_else(|| "-".to_owned(), |code| code.to_string()),
                            container.last_exit_code.map_or_else(|| "-".to_owned(), |code| code.to_string()),
                        ));
                    }
                }
                output.push('\n');
            }

            if !app.events.is_empty() {
                output.push_str("### Events\n\n");
                for event in &app.events {
                    output.push_str(&format!(
                        "- `{}` {} {} count={}: {}\n",
                        event.name,
                        event.kind.as_deref().unwrap_or("-"),
                        event.object.as_deref().unwrap_or("-"),
                        event
                            .count
                            .map_or_else(|| "-".to_owned(), |count| count.to_string()),
                        redact::text(event.message.as_deref().unwrap_or("-"))
                    ));
                }
                output.push('\n');
            }

            if !app.logs.is_empty() {
                output.push_str("### Logs\n\n");
                for (key, log) in &app.logs {
                    log_detail(&mut output, key, log);
                }
            }

            if !app.previous_logs.is_empty() {
                output.push_str("### Previous logs\n\n");
                for (key, log) in &app.previous_logs {
                    log_detail(&mut output, &format!("{key} (previous)"), log);
                }
            }
        }

        if !self.argocd.application_controller.is_empty() {
            output.push_str("### Argo CD application controller\n\n");
            log_block(&mut output, &self.argocd.application_controller.join("\n"));
        }
        if !self.argocd.repo_server.is_empty() {
            output.push_str("### Argo CD repo server\n\n");
            log_block(&mut output, &self.argocd.repo_server.join("\n"));
        }

        output
    }

    /// Returns a copy with every redactable field passed through the redactor.
    pub(super) fn redacted(&self) -> Self {
        let mut report = self.clone();
        report.summary = redact::text(&report.summary);
        for app in &mut report.apps {
            app.message = app.message.as_deref().map(redact::text);
            app.health_message = app.health_message.as_deref().map(redact::text);
            app.operation_message = app.operation_message.as_deref().map(redact::text);
            for resource in &mut app.resources {
                resource.message = redact::text(&resource.message);
            }
            for container in app
                .pods
                .iter_mut()
                .flat_map(|pod| pod.containers.iter_mut())
            {
                container.message = container.message.as_deref().map(redact::text);
            }
            for event in &mut app.events {
                event.message = event.message.as_deref().map(redact::text);
            }
            for log in app.logs.values_mut() {
                *log = redact::text(log);
            }
            for log in app.previous_logs.values_mut() {
                *log = redact::text(log);
            }
        }
        for line in report
            .argocd
            .application_controller
            .iter_mut()
            .chain(report.argocd.repo_server.iter_mut())
        {
            *line = redact::text(line);
        }
        report
    }
}

fn table_row(output: &mut String, field: &str, value: &str) {
    output.push_str(&format!("| {field} | {} |\n", table_cell(value)));
}

/// Escapes a value for a single Markdown table cell.
fn table_cell(value: &str) -> String {
    redact::text(value)
        .replace('|', "\\|")
        .replace(['\r', '\n'], " ")
}

fn log_detail(output: &mut String, summary: &str, log: &str) {
    let log = redact::text(log);
    let fence = fence_for(&log);
    output.push_str(&format!(
        "<details><summary>{summary}</summary>\n\n{fence}\n"
    ));
    output.push_str(&log);
    output.push_str(&format!("\n{fence}\n\n</details>\n\n"));
}

fn log_block(output: &mut String, log: &str) {
    let log = redact::text(log);
    let fence = fence_for(&log);
    output.push_str(&format!("{fence}\n{log}\n{fence}\n\n"));
}

/// Returns a backtick fence longer than any backtick run in `contents`.
fn fence_for(contents: &str) -> String {
    let mut longest = 0;
    let mut current = 0;
    for character in contents.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use crate::telemetry::RunResult;

    use super::*;
    use crate::diagnostics::model::{AppDiagnostics, ArgoCdDiagnostics};
    use astrarium_suite::types::AppName;

    fn report() -> DiagnosticsReport {
        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: "run".to_owned(),
            summary: "token=abc".to_owned(),
            apps: vec![AppDiagnostics {
                app: Some(AppName::new("alpha").expect("app")),
                result: RunResult::Failure,
                message: Some("password=hunter2".to_owned()),
                ..AppDiagnostics::default()
            }],
            argocd: ArgoCdDiagnostics::default(),
        }
    }

    #[test]
    fn markdown_summary_redacts_messages() {
        let markdown = report().summary_markdown();
        assert!(!markdown.contains("abc"));
        assert!(!markdown.contains("hunter2"));
        assert!(markdown.contains("alpha"));
    }

    #[test]
    fn markdown_table_cells_escape_pipes_and_line_breaks() {
        let mut report = report();
        let app = &mut report.apps[0];
        app.namespace = Some("alpha|beta".to_owned());
        app.phase = "wait\nphase\rone".to_owned();
        app.health = Some("Healthy".to_owned());

        let markdown = report.summary_markdown();
        assert!(markdown.contains("| namespace | alpha\\|beta |"));
        assert!(markdown.contains("| phase | wait phase one |"));
        assert!(markdown.contains("| health | Healthy |"));
        assert_eq!(markdown.matches("| field | value |").count(), 1);
    }

    #[test]
    fn markdown_log_fence_outgrows_backticks_in_the_log() {
        let mut report = report();
        report.apps[0].logs.insert(
            "alpha/alpha-pod/app".to_owned(),
            "before ```\nafter\n".to_owned(),
        );

        let markdown = report.summary_markdown();
        assert!(markdown.contains("<details><summary>alpha/alpha-pod/app</summary>\n\n````\n"));
        assert!(markdown.contains("before ```\nafter\n\n````\n\n</details>"));

        report.argocd.application_controller = vec!["failed with ``` in the message".to_owned()];
        let markdown = report.summary_markdown();
        assert!(markdown.contains("### Argo CD application controller\n\n````\nfailed"));
    }
}
