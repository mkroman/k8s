//! Failure diagnostics for a suite run.

use std::collections::HashSet;
use std::path::PathBuf;

use tracing::warn;

use astrarium_kube::kube::KubeApi;
use astrarium_observability::diagnostics::{AppRequest, DiagnosticsCollector, DiagnosticsRequest};
use astrarium_observability::telemetry::RunResult;
use astrarium_suite::manifest::{AppSpec, Manifest};
use astrarium_suite::plan::Plan;

use super::report::AppRunResult;

/// Collects and writes diagnostics for a failed app, returning the report path.
pub(super) async fn collect_diagnostics(
    kube: &dyn KubeApi,
    manifest: &Manifest,
    plan: &Plan,
    run_id: &str,
    results: &[AppRunResult],
    failed: &AppSpec,
    message: &str,
) -> Option<PathBuf> {
    let mut request = DiagnosticsRequest::new(run_id, format!("app {} failed", failed.name));
    let completed: HashSet<&str> = results.iter().map(|result| result.app.as_str()).collect();
    for planned in &plan.apps {
        let app = manifest.app(planned.name.as_str())?;
        let result = if app.name == failed.name {
            RunResult::Failure
        } else if completed.contains(app.name.as_str()) {
            RunResult::Success
        } else {
            RunResult::Skip
        };
        let mut app_request = AppRequest::new(
            app.name.clone(),
            app.namespace.clone(),
            format!("app.{}", result.as_str()),
            result,
        );
        if app.name == failed.name {
            app_request = app_request.with_message(message.to_owned());
        }
        request = request.with_app(app_request);
    }

    let directory = manifest.project.root.join("diagnostics").join(run_id);
    let collector = DiagnosticsCollector::new(kube, manifest.argocd.namespace.as_str());
    let report = collector.collect(request).await;
    match report.write(&directory) {
        Ok(path) => {
            if let Err(error) = report.emit_ci() {
                warn!(%error, "failed to publish diagnostics to the CI summary");
            }
            Some(path)
        }
        Err(error) => {
            warn!(%error, "failed to write diagnostics");
            None
        }
    }
}
