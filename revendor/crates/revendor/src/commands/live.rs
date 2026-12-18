//! Human-readable rendering for live dependency discovery and explanation.

use std::fmt::Write as _;

use revendor_core::{
    DependencyArtifactLock, DependencyBump, DependencyLock, DependencyProofLock,
    DependencySettings, DependencySource, OccurrenceLocator, OccurrenceValue, PinPolicy,
    ProofConfig, Representation, WorkflowEnvLayout, WorkflowScope,
};
use revendor_live::{
    DependencySourceSpec, DiscoveredDependency, DiscoveredOccurrence, Discovery, YamlPath,
};

/// Renders a deterministic human summary of discovered live dependencies.
#[must_use]
pub(super) fn render_discovery(discovery: &Discovery, defaults: &DependencySettings) -> String {
    let mut output = String::new();
    if discovery.dependencies.is_empty() {
        output.push_str("no live dependencies discovered\n");
        return output;
    }
    let _ = writeln!(output, "dependencies: {}", discovery.dependencies.len());
    let mut dependencies: Vec<&DiscoveredDependency> = discovery.dependencies.iter().collect();
    dependencies.sort_by(|left, right| left.name.cmp(&right.name));
    for (index, dependency) in dependencies.into_iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        write_dependency_header(&mut output, dependency);
        let _ = writeln!(
            output,
            "  policy: {}",
            effective_policy_label(defaults, dependency)
        );
        write_dependency_metadata(&mut output, dependency);
        write_occurrences(&mut output, &dependency.occurrences);
    }
    output
}

/// Renders the human explanation of one dependency and its optional lock.
#[must_use]
pub(super) fn render_explanation(
    dependency: &DiscoveredDependency,
    defaults: &DependencySettings,
    lock: Option<&DependencyLock>,
    lock_path: &str,
) -> String {
    let mut output = String::new();
    write_dependency_header(&mut output, dependency);
    let _ = writeln!(
        output,
        "  policy defaults: {}",
        defaults_policy_label(defaults)
    );
    let _ = writeln!(
        output,
        "  policy overrides: {}",
        overrides_policy_label(dependency)
    );
    let _ = writeln!(
        output,
        "  policy effective: {}",
        effective_policy_label(defaults, dependency)
    );
    write_dependency_metadata(&mut output, dependency);
    write_occurrences(&mut output, &dependency.occurrences);
    write_lock(&mut output, lock, lock_path);
    output
}

/// Formats a live dependency source for human output.
#[must_use]
pub(super) fn source_label(source: &DependencySourceSpec) -> String {
    match source {
        DependencySourceSpec::GitHubRelease { repository, tag } => {
            format!("github.release {repository} (tag {tag})")
        }
        DependencySourceSpec::GitHubTags { repository, tag } => {
            format!("github.tags {repository} (tag {tag})")
        }
        DependencySourceSpec::OciImage { repository } => format!("oci.image {repository}"),
        DependencySourceSpec::Declaration { source } => {
            format!("declaration {}", core_source_label(source))
        }
    }
}

#[must_use]
fn core_source_label(source: &DependencySource) -> String {
    match source {
        DependencySource::GitHubRelease { repository, tag } => {
            format!("github.release {repository} (tag {tag})")
        }
        DependencySource::GitHubTags { repository, tag } => {
            format!("github.tags {repository} (tag {tag})")
        }
    }
}

/// Formats a live dependency occurrence locator for human output.
#[must_use]
pub(super) fn locator_label(locator: &OccurrenceLocator) -> String {
    match locator {
        OccurrenceLocator::YamlScalar { path } => {
            format!("yaml-scalar {}", path_label(path))
        }
        OccurrenceLocator::ArtifactHubImage { path, entry } => {
            format!("artifact-hub-image {} entry {entry:?}", path_label(path))
        }
        OccurrenceLocator::WorkflowEnv { scope, layout } => {
            format!(
                "workflow-env {} {}",
                workflow_scope_label(scope),
                workflow_layout_label(layout)
            )
        }
        OccurrenceLocator::ImageRefFile {} => "image-ref-file".to_owned(),
    }
}

#[must_use]
fn path_label(path: &[String]) -> String {
    YamlPath::new(path.iter().cloned()).to_string()
}

#[must_use]
fn workflow_scope_label(scope: &WorkflowScope) -> String {
    match scope {
        WorkflowScope::Workflow {} => "workflow".to_owned(),
        WorkflowScope::Job { job } => format!("job.{job}"),
        WorkflowScope::Step { job, step } => format!("job.{job}.step[{step:?}]"),
    }
}

#[must_use]
fn workflow_layout_label(layout: &WorkflowEnvLayout) -> String {
    match layout {
        WorkflowEnvLayout::Inline { env } => format!("inline({env})"),
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => format!("split-image-digest({image_env},{digest_env})"),
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => format!("split-repository-tag-digest({repository_env},{tag_env},{digest_env})"),
    }
}

/// Formats one occurrence's observed value for human output.
#[must_use]
pub(super) fn observed_label(observed: &OccurrenceValue) -> String {
    let raw = if observed.raw.is_empty() {
        "-"
    } else {
        observed.raw.as_str()
    };
    format!(
        "raw={raw} version={} tag={} digest={}",
        observed.version.as_deref().unwrap_or("-"),
        observed.tag.as_deref().unwrap_or("-"),
        observed.digest.as_deref().unwrap_or("-")
    )
}

/// Formats an occurrence representation.
#[must_use]
pub(super) const fn representation_label(representation: Representation) -> &'static str {
    match representation {
        Representation::Version => "version",
        Representation::Image => "image",
        Representation::Tag => "tag",
        Representation::Digest => "digest",
        Representation::Commit => "commit",
    }
}

/// Formats an occurrence pin policy.
#[must_use]
pub(super) const fn pin_label(pin: Option<PinPolicy>) -> &'static str {
    match pin {
        Some(PinPolicy::Tag) => "tag",
        Some(PinPolicy::TagAndDigest) => "tag-and-digest",
        Some(PinPolicy::Digest) => "digest",
        None => "none",
    }
}

/// Formats a proof configuration for human output.
#[must_use]
pub(super) fn proof_label(proof: &ProofConfig) -> String {
    match proof {
        ProofConfig::HelmRender {
            chart,
            release,
            values,
        } => format!(
            "helm.render chart={chart} release={} values=[{}]",
            release.as_deref().unwrap_or("-"),
            values.join(", ")
        ),
    }
}

/// Formats the catalog dependency policy defaults.
#[must_use]
pub(super) fn defaults_policy_label(defaults: &DependencySettings) -> String {
    format!(
        "max_bump={} min_age={} ready_after={}",
        defaults.max_bump.as_str(),
        defaults.min_age,
        defaults.ready_after
    )
}

/// Formats the overrides explicitly configured by a dependency.
#[must_use]
pub(super) fn overrides_policy_label(dependency: &DiscoveredDependency) -> String {
    let mut fields: Vec<String> = Vec::new();
    if let Some(bump) = dependency.max_bump {
        fields.push(format!("max_bump={}", bump.as_str()));
    }
    if let Some(min_age) = &dependency.min_age {
        fields.push(format!("min_age={min_age}"));
    }
    if let Some(ready_after) = &dependency.ready_after {
        fields.push(format!("ready_after={ready_after}"));
    }
    if fields.is_empty() {
        "none".to_owned()
    } else {
        fields.join(" ")
    }
}

/// Formats the effective policy after applying dependency overrides to defaults.
#[must_use]
pub(super) fn effective_policy_label(
    defaults: &DependencySettings,
    dependency: &DiscoveredDependency,
) -> String {
    let max_bump: DependencyBump = dependency.max_bump.unwrap_or(defaults.max_bump);
    let min_age = dependency.min_age.as_deref().unwrap_or(&defaults.min_age);
    let ready_after = dependency
        .ready_after
        .as_deref()
        .unwrap_or(&defaults.ready_after);
    format!(
        "max_bump={} min_age={min_age} ready_after={ready_after}",
        max_bump.as_str()
    )
}

fn write_dependency_header(output: &mut String, dependency: &DiscoveredDependency) {
    let _ = writeln!(output, "dependency {}", dependency.name);
    if let Some(description) = &dependency.description {
        let _ = writeln!(output, "  description: {description}");
    }
    let _ = writeln!(output, "  source: {}", source_label(&dependency.source));
}

fn write_dependency_metadata(output: &mut String, dependency: &DiscoveredDependency) {
    if !dependency.proofs.is_empty() {
        let proofs: Vec<String> = dependency.proofs.iter().map(proof_label).collect();
        let _ = writeln!(output, "  proofs: {}", proofs.join("; "));
    }
    if !dependency.requires_images.is_empty() {
        let _ = writeln!(
            output,
            "  requires_images: {}",
            dependency.requires_images.join(", ")
        );
    }
}

fn write_occurrences(output: &mut String, occurrences: &[DiscoveredOccurrence]) {
    let _ = writeln!(output, "  occurrences ({}):", occurrences.len());
    for occurrence in occurrences {
        let _ = writeln!(output, "    - file: {}", occurrence.file);
        let _ = writeln!(
            output,
            "      locator: {}",
            locator_label(&occurrence.locator)
        );
        let _ = writeln!(
            output,
            "      adapter: {}@{}",
            occurrence.adapter, occurrence.adapter_version
        );
        let _ = writeln!(
            output,
            "      representation: {} pin: {}",
            representation_label(occurrence.representation),
            pin_label(occurrence.pin)
        );
        if let Some(artifact) = &occurrence.artifact {
            let _ = writeln!(output, "      artifact: {artifact}");
        }
        let _ = writeln!(
            output,
            "      observed: {}",
            observed_label(&occurrence.observed)
        );
    }
}

fn write_lock(output: &mut String, lock: Option<&DependencyLock>, lock_path: &str) {
    let Some(lock) = lock else {
        let _ = writeln!(output, "  lock: missing ({lock_path})");
        return;
    };
    let _ = writeln!(output, "  lock: present ({lock_path})");
    let _ = writeln!(output, "    version: {} (tag {})", lock.version, lock.tag);
    let _ = writeln!(
        output,
        "    format: {} (tool {})",
        lock.format, lock.tool_version
    );
    let _ = writeln!(output, "    hold: {}", lock.hold);
    let _ = writeln!(output, "    recipe_hash: {}", lock.recipe_hash);
    if let Some(source_ref) = &lock.source_ref {
        let _ = writeln!(output, "    source_ref: {source_ref}");
    }
    let _ = writeln!(output, "    artifacts ({}):", lock.artifacts.len());
    for artifact in &lock.artifacts {
        write_artifact(output, artifact);
    }
    let _ = writeln!(output, "    proofs ({}):", lock.proofs.len());
    for proof in &lock.proofs {
        write_proof(output, proof);
    }
    let _ = writeln!(output, "    occurrences: {}", lock.occurrences.len());
}

fn write_artifact(output: &mut String, artifact: &DependencyArtifactLock) {
    let _ = writeln!(
        output,
        "      - {}: {}/{}:{}@{} kind={}",
        artifact.name,
        artifact.registry,
        artifact.repository,
        artifact.tag,
        artifact.digest,
        artifact.kind.as_deref().unwrap_or("-")
    );
}

fn write_proof(output: &mut String, proof: &DependencyProofLock) {
    let _ = writeln!(
        output,
        "      - {} basis={} result={}",
        proof.kind,
        proof.basis,
        proof.result.as_deref().unwrap_or("-")
    );
}

#[cfg(test)]
mod tests {
    use revendor_core::{
        DependencyArtifactLock, DependencyBump, DependencyLock, DependencyOccurrenceLock,
        DependencyProofLock, DependencySettings, DependencySource, OccurrenceLocator,
        OccurrenceValue, PinPolicy, ProofConfig, Representation, WorkflowEnvLayout, WorkflowScope,
    };
    use revendor_live::{
        DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency, DiscoveredOccurrence,
        Discovery,
    };

    fn occurrence(
        file: &str,
        locator: OccurrenceLocator,
        representation: Representation,
        pin: Option<PinPolicy>,
        observed: OccurrenceValue,
    ) -> DiscoveredOccurrence {
        DiscoveredOccurrence {
            file: file.to_owned(),
            adapter: "helm.chart.app-version".to_owned(),
            adapter_version: 1,
            locator,
            representation,
            pin,
            artifact: None,
            observed,
        }
    }

    fn dependency() -> DiscoveredDependency {
        DiscoveredDependency {
            name: "demo".to_owned(),
            description: Some("Demo dependency".to_owned()),
            source: DependencySourceSpec::Declaration {
                source: DependencySource::GitHubRelease {
                    repository: "owner/demo".to_owned(),
                    tag: "v{version}".to_owned(),
                },
            },
            max_bump: Some(DependencyBump::Patch),
            min_age: Some("1h".to_owned()),
            ready_after: Some("5m".to_owned()),
            requires_images: vec!["ghcr.io/owner/demo".to_owned()],
            proofs: vec![ProofConfig::HelmRender {
                chart: "charts/demo".to_owned(),
                release: Some("demo".to_owned()),
                values: vec!["values.yaml".to_owned()],
            }],
            declarations: vec![DiscoveredDeclaration {
                index: 0,
                file: "apps/demo/values.yaml".to_owned(),
                path: vec!["image".to_owned(), "tag".to_owned()],
            }],
            occurrences: vec![occurrence(
                "apps/demo/values.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                Representation::Version,
                None,
                OccurrenceValue {
                    raw: "1.2.3".to_owned(),
                    version: Some("1.2.3".to_owned()),
                    tag: None,
                    digest: None,
                },
            )],
        }
    }

    #[test]
    fn renders_empty_discovery_clearly() {
        let rendered =
            super::render_discovery(&Discovery::default(), &DependencySettings::default());
        assert_eq!(
            rendered, "no live dependencies discovered\n",
            "empty discovery should render a clear message"
        );
    }

    #[test]
    fn sorts_discovery_dependencies_deterministically() {
        let mut second = dependency();
        second.name = "alpha".to_owned();
        second.description = None;
        second.source = DependencySourceSpec::OciImage {
            repository: "ghcr.io/owner/alpha".to_owned(),
        };
        second.max_bump = None;
        second.min_age = None;
        second.ready_after = None;
        second.requires_images.clear();
        second.proofs.clear();
        second.declarations.clear();
        second.occurrences = vec![occurrence(
            "values.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["image".to_owned()],
            },
            Representation::Image,
            Some(PinPolicy::Tag),
            OccurrenceValue {
                raw: "ghcr.io/owner/alpha:v1".to_owned(),
                version: Some("1".to_owned()),
                tag: Some("v1".to_owned()),
                digest: None,
            },
        )];
        let discovery = Discovery {
            dependencies: vec![dependency(), second],
        };
        let rendered = super::render_discovery(&discovery, &DependencySettings::default());
        let alpha = rendered.find("dependency alpha").expect("alpha summary");
        let demo = rendered.find("dependency demo").expect("demo summary");
        assert!(alpha < demo, "alpha should sort before demo: {rendered}");
        assert!(
            rendered.contains("source: oci.image ghcr.io/owner/alpha"),
            "{rendered}"
        );
        assert!(
            rendered.contains("policy: max_bump=minor min_age=0s ready_after=10m"),
            "{rendered}"
        );
        assert!(
            rendered.contains("source: declaration github.release owner/demo (tag v{version})"),
            "{rendered}"
        );
        assert!(
            rendered.contains("policy: max_bump=patch min_age=1h ready_after=5m"),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                "proofs: helm.render chart=charts/demo release=demo values=[values.yaml]"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains("requires_images: ghcr.io/owner/demo"),
            "{rendered}"
        );
        assert!(
            rendered.contains("locator: yaml-scalar image.tag"),
            "{rendered}"
        );
        assert!(
            rendered.contains("adapter: helm.chart.app-version@1"),
            "{rendered}"
        );
        assert!(
            rendered.contains("representation: version pin: none"),
            "{rendered}"
        );
        assert!(
            rendered.contains("observed: raw=1.2.3 version=1.2.3 tag=- digest=-"),
            "{rendered}"
        );
    }

    #[test]
    fn renders_policy_defaults_overrides_and_effective_values() {
        let defaults = DependencySettings::default();
        let dependency = dependency();
        assert_eq!(
            super::defaults_policy_label(&defaults),
            "max_bump=minor min_age=0s ready_after=10m"
        );
        assert_eq!(
            super::overrides_policy_label(&dependency),
            "max_bump=patch min_age=1h ready_after=5m"
        );
        assert_eq!(
            super::effective_policy_label(&defaults, &dependency),
            "max_bump=patch min_age=1h ready_after=5m"
        );

        let mut plain = dependency;
        plain.max_bump = None;
        plain.min_age = None;
        plain.ready_after = None;
        assert_eq!(super::overrides_policy_label(&plain), "none");
        assert_eq!(
            super::effective_policy_label(&defaults, &plain),
            "max_bump=minor min_age=0s ready_after=10m"
        );
    }

    #[test]
    fn renders_locator_and_observed_variants() {
        assert_eq!(
            super::locator_label(&OccurrenceLocator::ArtifactHubImage {
                path: vec!["annotations".to_owned(), "artifacthub.io/images".to_owned()],
                entry: "app".to_owned(),
            }),
            "artifact-hub-image annotations[\"artifacthub.io/images\"] entry \"app\""
        );
        assert_eq!(
            super::locator_label(&OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Job {
                    job: "build".to_owned(),
                },
                layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                    repository_env: "REPOSITORY".to_owned(),
                    tag_env: "TAG".to_owned(),
                    digest_env: "DIGEST".to_owned(),
                },
            }),
            "workflow-env job.build split-repository-tag-digest(REPOSITORY,TAG,DIGEST)"
        );
        assert_eq!(
            super::locator_label(&OccurrenceLocator::ImageRefFile {}),
            "image-ref-file"
        );
        assert_eq!(
            super::observed_label(&OccurrenceValue {
                raw: String::new(),
                version: None,
                tag: Some("v1".to_owned()),
                digest: Some(format!("sha256:{}", "a".repeat(64))),
            }),
            format!("raw=- version=- tag=v1 digest=sha256:{}", "a".repeat(64))
        );
        assert_eq!(
            super::source_label(&DependencySourceSpec::GitHubTags {
                repository: "owner/demo".to_owned(),
                tag: "{version}".to_owned(),
            }),
            "github.tags owner/demo (tag {version})"
        );
    }

    #[test]
    fn renders_explanation_with_defaults_and_lock_details() {
        let dependency = dependency();
        let defaults = DependencySettings::default();
        let lock = DependencyLock {
            format: 1,
            tool_version: "0.2.7".to_owned(),
            name: "demo".to_owned(),
            recipe_hash: format!("sha256:{}", "a".repeat(64)),
            version: "1.2.3".to_owned(),
            tag: "v1.2.3".to_owned(),
            hold: false,
            source_ref: Some("github.release:1".to_owned()),
            artifacts: vec![DependencyArtifactLock {
                name: "app".to_owned(),
                registry: "ghcr.io".to_owned(),
                repository: "owner/demo".to_owned(),
                tag: "v1.2.3".to_owned(),
                digest: format!("sha256:{}", "b".repeat(64)),
                kind: Some("oci-image".to_owned()),
            }],
            occurrences: vec![DependencyOccurrenceLock {
                file: "apps/demo/values.yaml".to_owned(),
                adapter: "helm.chart.app-version".to_owned(),
                adapter_version: 1,
                locator: OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                representation: Representation::Version,
                pin: None,
                artifact: None,
                observed: OccurrenceValue {
                    raw: "1.2.3".to_owned(),
                    version: Some("1.2.3".to_owned()),
                    tag: None,
                    digest: None,
                },
                proof_basis: None,
            }],
            proofs: vec![DependencyProofLock {
                kind: "helm.render".to_owned(),
                basis: "chart".to_owned(),
                result: Some("ok".to_owned()),
            }],
        };
        let rendered = super::render_explanation(
            &dependency,
            &defaults,
            Some(&lock),
            "revendor/locks/dependencies/demo.toml",
        );
        assert!(
            rendered.contains("policy defaults: max_bump=minor min_age=0s ready_after=10m"),
            "{rendered}"
        );
        assert!(
            rendered.contains("policy overrides: max_bump=patch min_age=1h ready_after=5m"),
            "{rendered}"
        );
        assert!(
            rendered.contains("policy effective: max_bump=patch min_age=1h ready_after=5m"),
            "{rendered}"
        );
        assert!(
            rendered.contains("lock: present (revendor/locks/dependencies/demo.toml)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("version: 1.2.3 (tag v1.2.3)"),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!(
                "- app: ghcr.io/owner/demo:v1.2.3@sha256:{} kind=oci-image",
                "b".repeat(64)
            )),
            "{rendered}"
        );
        assert!(
            rendered.contains("- helm.render basis=chart result=ok"),
            "{rendered}"
        );

        let missing = super::render_explanation(
            &dependency,
            &defaults,
            None,
            "revendor/locks/dependencies/demo.toml",
        );
        assert!(
            missing.contains("lock: missing (revendor/locks/dependencies/demo.toml)"),
            "{missing}"
        );
    }
}
