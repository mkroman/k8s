//! Report-wide redaction before diagnostics are serialized.
//!
//! Collection redacts most fields, but diagnostics built from external sources
//! or in tests can still contain credential-shaped values. [`DiagnosticsReport::redacted`]
//! clones the report and applies `astrarium_toolchain::redact` to every
//! free-form message, log and Argo CD error line so `diagnostics.json` cannot
//! leak secrets.

use astrarium_toolchain::redact;

use super::report::DiagnosticsReport;

impl DiagnosticsReport {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use astrarium_suite::AppName;
    use jiff::Timestamp;

    use super::DiagnosticsReport;
    use crate::diagnostics::report::{
        AppDiagnostics, ArgoCdDiagnostics, ContainerDiagnostic, EventDiagnostic, PodDiagnostic,
        ResourceDiagnostic,
    };
    use crate::telemetry::RunResult;

    const REDACTED: &str = "token=<redacted>";

    fn report() -> DiagnosticsReport {
        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: "run-1".to_owned(),
            summary: "token=summary-secret".to_owned(),
            apps: vec![AppDiagnostics {
                app: Some(AppName::new("alpha").expect("app")),
                namespace: Some("alpha".to_owned()),
                phase: "wait".to_owned(),
                result: RunResult::Failure,
                message: Some("token=message-secret".to_owned()),
                health: Some("Degraded".to_owned()),
                health_message: Some("token=health-secret".to_owned()),
                sync: Some("OutOfSync".to_owned()),
                revision: Some("abc123".to_owned()),
                operation: Some("Running".to_owned()),
                operation_message: Some("token=operation-secret".to_owned()),
                resources: vec![ResourceDiagnostic {
                    api_version: "v1".to_owned(),
                    kind: "Secret".to_owned(),
                    namespace: Some("alpha".to_owned()),
                    name: "credentials".to_owned(),
                    message: "token=resource-secret".to_owned(),
                }],
                pods: vec![PodDiagnostic {
                    namespace: "alpha".to_owned(),
                    name: "alpha-pod".to_owned(),
                    phase: Some("Running".to_owned()),
                    node: Some("node-a".to_owned()),
                    restarts: 1,
                    containers: vec![ContainerDiagnostic {
                        name: "app".to_owned(),
                        message: Some("token=container-secret".to_owned()),
                        ..ContainerDiagnostic::default()
                    }],
                }],
                events: vec![EventDiagnostic {
                    namespace: Some("alpha".to_owned()),
                    name: "alpha-event".to_owned(),
                    reason: Some("Failed".to_owned()),
                    message: Some("token=event-secret".to_owned()),
                    kind: Some("Pod".to_owned()),
                    object: Some("alpha-pod".to_owned()),
                    count: Some(1),
                    last_timestamp: None,
                }],
                logs: BTreeMap::from([(
                    "alpha/alpha-pod/app".to_owned(),
                    "token=log-secret".to_owned(),
                )]),
                previous_logs: BTreeMap::from([(
                    "alpha/alpha-pod/app".to_owned(),
                    "token=previous-secret".to_owned(),
                )]),
            }],
            argocd: ArgoCdDiagnostics {
                application_controller: vec!["token=controller-secret".to_owned()],
                repo_server: vec!["token=repo-secret".to_owned()],
            },
        }
    }

    #[test]
    fn redacted_covers_every_free_form_field() {
        let redacted = report().redacted();
        let app = &redacted.apps[0];

        assert_eq!(redacted.summary, REDACTED);
        assert_eq!(app.message.as_deref(), Some(REDACTED));
        assert_eq!(app.health_message.as_deref(), Some(REDACTED));
        assert_eq!(app.operation_message.as_deref(), Some(REDACTED));
        assert_eq!(app.resources[0].message, REDACTED);
        assert_eq!(app.pods[0].containers[0].message.as_deref(), Some(REDACTED));
        assert_eq!(app.events[0].message.as_deref(), Some(REDACTED));
        assert_eq!(app.logs["alpha/alpha-pod/app"], REDACTED);
        assert_eq!(app.previous_logs["alpha/alpha-pod/app"], REDACTED);
        assert_eq!(redacted.argocd.application_controller[0], REDACTED);
        assert_eq!(redacted.argocd.repo_server[0], REDACTED);
    }

    #[test]
    fn redacted_preserves_non_redactable_fields() {
        let redacted = report().redacted();
        let app = &redacted.apps[0];

        assert_eq!(redacted.run_id, "run-1");
        assert_eq!(app.namespace.as_deref(), Some("alpha"));
        assert_eq!(app.phase, "wait");
        assert_eq!(app.health.as_deref(), Some("Degraded"));
        assert_eq!(app.resources[0].name, "credentials");
        assert_eq!(app.pods[0].containers[0].name, "app");
        assert_eq!(app.events[0].name, "alpha-event");
    }
}
