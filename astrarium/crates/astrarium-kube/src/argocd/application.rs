//! Argo CD Application builders.
//!
//! An Application points at a chart published to the local repository, passes
//! the merged values as `valuesObject`, and carries a sync wave derived from
//! the manifest dependency depth.

use std::collections::BTreeMap;

use serde_json::Value;

use astrarium_suite::ChartVersion;
use astrarium_suite::manifest::{AppSpec, Manifest, SyncPolicySpec};

use super::error::ArgoError;
use super::resources::{
    Application, ApplicationDestination, ApplicationSource, ApplicationSourceHelm, ApplicationSpec,
    ApplicationSyncPolicy, AutomatedSync, SYNC_WAVE_ANNOTATION, SyncRetry, SyncRetryBackoff,
};

/// The in-cluster destination used when a manifest does not name one.
pub const DEFAULT_DESTINATION_SERVER: &str = "https://kubernetes.default.svc";

/// A chart that has been published to the local repository.
///
/// The chart name, exact chart version and merged `valuesObject` are supplied
/// together so they cannot drift apart.
#[derive(Clone, Debug)]
pub struct PublishedChart {
    /// The repository base URL, without a trailing slash.
    pub repository_url: String,
    /// The chart name as it appears in `index.yaml`.
    pub chart_name: String,
    /// The exact chart version.
    pub version: ChartVersion,
    /// The values passed as `source.helm.valuesObject`.
    pub values: Value,
}

impl PublishedChart {
    /// Creates a published chart reference.
    #[must_use]
    pub fn new(
        repository_url: impl Into<String>,
        chart_name: impl Into<String>,
        version: ChartVersion,
        values: Value,
    ) -> Self {
        let repository_url: String = repository_url.into();
        let chart_name: String = chart_name.into();
        Self {
            repository_url,
            chart_name,
            version,
            values,
        }
    }
}

impl ApplicationSpec {
    /// Converts a native app definition into an Argo CD Application spec.
    ///
    /// The source is a Helm repository source with an exact
    /// `targetRevision`; the merged values are sent as `valuesObject` so JSON
    /// booleans and numbers are preserved.
    #[must_use]
    pub fn from_app(app: &AppSpec, chart: &PublishedChart, destination_server: &str) -> Self {
        let project = app
            .project
            .as_ref()
            .map_or_else(|| app.name.to_string(), ToString::to_string);
        Self {
            project,
            source: ApplicationSource {
                repo_url: chart.repository_url.clone(),
                chart: Some(chart.chart_name.clone()),
                target_revision: Some(chart.version.to_string()),
                helm: Some(ApplicationSourceHelm {
                    release_name: Some(app.release_name().to_owned()),
                    values_object: Some(chart.values.clone()),
                }),
            },
            destination: ApplicationDestination {
                server: Some(destination_server.to_owned()),
                name: None,
                namespace: app.namespace.to_string(),
            },
            sync_policy: Some(ApplicationSyncPolicy::from_sync_policy(&app.sync_policy)),
        }
    }
}

impl ApplicationSyncPolicy {
    /// Converts a native sync policy definition.
    #[must_use]
    pub fn from_sync_policy(policy: &SyncPolicySpec) -> Self {
        Self {
            automated: policy.automated.then_some(AutomatedSync {
                prune: policy.prune,
                self_heal: policy.self_heal,
                allow_empty: false,
            }),
            sync_options: policy.sync_options.clone(),
            retry: Some(SyncRetry {
                limit: policy.retry_limit,
                backoff: SyncRetryBackoff {
                    duration: policy.retry_backoff.to_string(),
                    factor: 2,
                    max_duration: policy.retry_max_duration.to_string(),
                },
            }),
        }
    }
}

impl From<&SyncPolicySpec> for ApplicationSyncPolicy {
    fn from(policy: &SyncPolicySpec) -> Self {
        Self::from_sync_policy(policy)
    }
}

/// Builds the Application annotations from the manifest and the dependency
/// depth.
///
/// A manifest sync-wave annotation wins over the computed wave.
#[must_use]
pub fn application_annotations(app: &AppSpec, sync_wave: i32) -> BTreeMap<String, String> {
    let mut annotations = app.annotations.clone();
    annotations
        .entry(SYNC_WAVE_ANNOTATION.to_owned())
        .or_insert_with(|| sync_wave.to_string());
    annotations
}

/// Builds an Application in the Argo CD namespace.
#[must_use]
pub fn application(
    app: &AppSpec,
    chart: &PublishedChart,
    argocd_namespace: &str,
    destination_server: &str,
    sync_wave: i32,
) -> Application {
    let spec = ApplicationSpec::from_app(app, chart, destination_server);
    let mut resource = Application::new(app.name.as_str(), spec);
    resource.metadata.namespace = Some(argocd_namespace.to_owned());
    resource.metadata.annotations = Some(application_annotations(app, sync_wave));
    resource
}

/// Builds an Application and derives its sync wave from the manifest.
///
/// # Errors
///
/// Returns [`ArgoError::Manifest`] when the app's dependency depth cannot be
/// resolved.
pub fn application_for_manifest(
    manifest: &Manifest,
    app: &AppSpec,
    chart: &PublishedChart,
    argocd_namespace: &str,
    destination_server: &str,
) -> Result<Application, ArgoError> {
    let depth = manifest.depth(&app.name)?;
    Ok(application(
        app,
        chart,
        argocd_namespace,
        destination_server,
        sync_wave_for_depth(depth),
    ))
}

/// Converts a dependency depth into a sync wave.
#[must_use]
pub fn sync_wave_for_depth(depth: u32) -> i32 {
    i32::try_from(depth).unwrap_or(i32::MAX)
}

/// Returns the sync wave of an Application, defaulting to zero.
#[must_use]
pub fn sync_wave(application: &Application) -> i32 {
    application
        .metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(SYNC_WAVE_ANNOTATION))
        .and_then(|wave| wave.parse::<i32>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use astrarium_suite::ChartVersion;
    use astrarium_suite::manifest::Manifest;

    use super::*;

    fn version(value: &str) -> ChartVersion {
        value.parse::<ChartVersion>().expect("chart version")
    }

    const MANIFEST: &str = r#"
[project]
name = "suite"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
description = "Demo project"
source_repositories = ["*"]
destinations = [{ namespace = "demo" }]
namespace_resource_whitelist = []

[[namespaces]]
name = "demo"
labels = { "pod-security.kubernetes.io/enforce" = "restricted" }
annotations = { "example.test/owner" = "suite" }

[[apps]]
name = "demo"
namespace = "demo"
source = "demo"
inline_values = { replicaCount = 1 }
annotations = { "example.test/owner" = "suite" }
"#;

    fn fixture() -> Manifest {
        Manifest::from_toml_str(MANIFEST, Path::new(".")).expect("manifest")
    }

    fn chart() -> PublishedChart {
        PublishedChart::new(
            "http://127.0.0.1:1234",
            "demo",
            version("0.1.0"),
            json!({
                "replicaCount": 1,
                "enabled": true,
                "image": {"tag": "v1.2.3"},
            }),
        )
    }

    #[test]
    fn application_serialization_snapshot() {
        let manifest = fixture();
        let app = manifest.app("demo").expect("app");
        let application = application_for_manifest(
            &manifest,
            app,
            &chart(),
            "argocd",
            DEFAULT_DESTINATION_SERVER,
        )
        .expect("application");
        let value = serde_json::to_value(&application).expect("JSON");
        insta::assert_json_snapshot!("application_serialization", value);
        assert_eq!(sync_wave(&application), 0);
    }

    #[test]
    fn sync_wave_comes_from_the_dependency_depth() {
        let source = r#"
[project]
name = "suite"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
source_repositories = ["*"]
destinations = [{ namespace = "demo" }]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
source = "demo"

[[apps]]
name = "beta"
namespace = "demo"
project = "demo"
source = "beta"
requires = ["demo"]
"#;
        let manifest = Manifest::from_toml_str(source, Path::new(".")).expect("manifest");
        let app = manifest.app("beta").expect("app");
        let resource = application_for_manifest(
            &manifest,
            app,
            &PublishedChart::new("http://127.0.0.1:1234", "beta", version("0.1.0"), json!({})),
            "argocd",
            DEFAULT_DESTINATION_SERVER,
        )
        .expect("application");
        assert_eq!(sync_wave(&resource), 1);

        // An explicit manifest annotation wins over the computed wave.
        let mut annotated = manifest.app("beta").expect("app").clone();
        annotated
            .annotations
            .insert(SYNC_WAVE_ANNOTATION.to_owned(), "-5".to_owned());
        let annotated_resource = application(
            &annotated,
            &PublishedChart::new("http://127.0.0.1:1234", "beta", version("0.1.0"), json!({})),
            "argocd",
            DEFAULT_DESTINATION_SERVER,
            1,
        );
        assert_eq!(
            sync_wave(&annotated_resource),
            -5,
            "the manifest annotation must win over the computed wave"
        );
    }
}
