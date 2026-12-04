//! Argo CD control-plane log collection.
//!
//! Collects error-shaped lines from the Argo CD application controller and
//! repo server so a failed sync can be explained without a live cluster.

use k8s_openapi::api::core::v1::Pod;
use tracing::warn;

use astrarium_kube::kube::{KubeApi, LogRequest, POD};
use astrarium_toolchain::redact;

use crate::diagnostics::report::ArgoCdDiagnostics;

/// Collects error-shaped lines from the Argo CD control plane in `namespace`.
///
/// Each container log keeps its last `error_limit` matching lines. A failed
/// list or log request is logged and skipped, so the result is never an error.
pub(super) async fn collect(
    kube: &dyn KubeApi,
    namespace: &str,
    log_tail_lines: u32,
    error_limit: usize,
) -> ArgoCdDiagnostics {
    let mut diagnostics = ArgoCdDiagnostics::default();
    let objects = match kube.list(POD, Some(namespace.to_owned()), None).await {
        Ok(objects) => objects,
        Err(error) => {
            warn!(%error, "failed to list Argo CD pods for diagnostics");
            return diagnostics;
        }
    };

    let mut pods: Vec<Pod> = objects
        .iter()
        .filter_map(|object| serde_json::from_value::<Pod>(serde_json::to_value(object).ok()?).ok())
        .collect();
    pods.sort_by(|left, right| left.metadata.name.cmp(&right.metadata.name));

    for pod in pods {
        let Some(name) = pod.metadata.name.clone() else {
            continue;
        };
        let target = if name.starts_with("argocd-application-controller") {
            &mut diagnostics.application_controller
        } else if name.starts_with("argocd-repo-server") {
            &mut diagnostics.repo_server
        } else {
            continue;
        };

        let containers: Vec<String> = pod.spec.as_ref().map_or_else(Vec::new, |spec| {
            spec.containers
                .iter()
                .map(|container| container.name.clone())
                .collect()
        });
        for container in containers {
            let request = LogRequest {
                namespace: namespace.to_owned(),
                pod: name.clone(),
                container: Some(container.clone()),
                previous: false,
                tail_lines: log_tail_lines,
            };
            match kube.logs(request).await {
                Ok(log) => {
                    for line in log.lines().filter(|line| is_error_line(line)) {
                        target.push(redact::text(&format!("{name}/{container}: {line}")));
                    }
                }
                Err(error) => {
                    warn!(
                        pod = %name,
                        %container,
                        %error,
                        "failed to read Argo CD logs for diagnostics"
                    );
                }
            }
        }
        let excess = target.len().saturating_sub(error_limit);
        if excess > 0 {
            target.drain(0..excess);
        }
    }

    diagnostics
}

fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "\"level\":\"error\"",
        "\"level\":\"warn\"",
        "error",
        "invalid",
        "failed",
        "forbidden",
        "unable",
        "timeout",
        "timed out",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
