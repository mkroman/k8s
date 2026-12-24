//! Chart-local e2e metadata loading and validation.
//!
//! Metadata files live at `<source>/<e2e_file>` inside each catalogue
//! application's source directory and are strict `applications:` maps parsed
//! with the suite's public [`E2eFile`] and [`E2eApp`] types. Every worktree
//! `**/tests/e2e.yaml` file is parsed strictly, including dormant files under
//! directories no catalogue application references; dormant files are
//! schema-checked only and never produce orphan-key errors. Files under active
//! source directories must key only Applications that use that source
//! directory, and missing files or missing Application keys simply opt an app
//! out.
//!
//! Leading `# yaml-language-server: $schema=...` editor magic comments are
//! ordinary YAML comments and are ignored by strict parsing; `extra_manifests`
//! and other field validation is unaffected.
//!
//! Active metadata is also checked with the base adapter's rules:
//! `extra_manifests` must be clean non-empty repository-relative paths,
//! `upgrade.from_values` must be relative to the chart, normalized and present
//! on disk even when the upgrade test is disabled, upgrade security profiles
//! must be `restricted` or `none`, enabled upgrades require at least one
//! `from_values` file, `requires` entries must belong to the opted-in e2e set,
//! and Kustomize applications cannot declare upgrade blocks. Findings are
//! reported through the Helm stage report and counted as checks when present.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use astrarium_suite::manifest::{CatalogUpgrade, E2eFile, normalize_lexically};

use super::CatalogEntry;
use crate::paths;
use crate::report::Finding;
use crate::worktree;

const STAGE: &str = "helm";

/// Loads and validates chart-local e2e metadata.
///
/// Active source directories read `root/<source>/<e2e_file>` and attach
/// matching `applications.<name>` entries to `entries`. Every other discovered
/// `**/tests/e2e.yaml` file is strictly schema-validated as a dormant file.
/// Invalid metadata produces one finding per problem; attached metadata has
/// normalized relative `upgrade.from_values` paths (invalid paths are dropped
/// after reporting).
#[must_use]
pub fn load_local_e2e_metadata(
    root: &Path,
    e2e_file: &Path,
    entries: &mut [CatalogEntry],
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut active_paths = BTreeSet::new();
    load_active_files(root, e2e_file, entries, &mut active_paths, &mut findings);
    validate_requires(e2e_file, entries, &mut findings);
    validate_kustomize_upgrades(root, e2e_file, entries, &mut findings);
    validate_worktree_files(root, &active_paths, &mut findings);
    findings.sort();
    findings
}

fn load_active_files(
    root: &Path,
    e2e_file: &Path,
    entries: &mut [CatalogEntry],
    active_paths: &mut BTreeSet<PathBuf>,
    findings: &mut Vec<Finding>,
) {
    let mut by_source: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_source
            .entry(entry.source.clone())
            .or_default()
            .push(index);
    }
    for (source, indexes) in by_source {
        let relative_file = normalize_lexically(&source.join(e2e_file));
        active_paths.insert(relative_file.clone());
        let absolute_file = root.join(&relative_file);
        let source_text = match fs::read_to_string(&absolute_file) {
            Ok(source_text) => source_text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                findings.push(finding(
                    &relative_file,
                    format!("e2e {}", relative_file.display()),
                    format!("failed to read chart-local e2e metadata: {error}"),
                ));
                continue;
            }
        };
        let file: E2eFile = match yaml_serde::from_str(&source_text) {
            Ok(file) => file,
            Err(error) => {
                findings.push(finding(
                    &relative_file,
                    format!("e2e {}", relative_file.display()),
                    format!("failed to parse chart-local e2e metadata: {error}"),
                ));
                continue;
            }
        };
        let expected: BTreeMap<String, usize> = indexes
            .iter()
            .map(|index| (entries[*index].name.clone(), *index))
            .collect();
        for (app, mut metadata) in file.applications {
            let Some(index) = expected.get(&app).copied() else {
                findings.push(finding(
                    &relative_file,
                    format!("app {app}"),
                    format!(
                        "chart-local e2e file {} declares unknown application {app:?} for source directory {}",
                        relative_file.display(),
                        source.display()
                    ),
                ));
                continue;
            };
            validate_extra_manifests(&app, &relative_file, &metadata.extra_manifests, findings);
            validate_upgrade(
                root,
                &source,
                &app,
                &relative_file,
                &mut metadata.upgrade,
                findings,
            );
            entries[index].e2e = Some(metadata);
        }
    }
}

fn validate_extra_manifests(
    app: &str,
    file: &Path,
    manifests: &[PathBuf],
    findings: &mut Vec<Finding>,
) {
    for path in manifests {
        if !is_clean_relative_path(path) {
            findings.push(finding(
                file,
                format!("app {app}"),
                format!(
                    "e2e app {app:?} extra_manifests entry {} must be a non-empty repository-relative path without `.` or `..` components",
                    path.display()
                ),
            ));
        }
    }
}

fn validate_upgrade(
    root: &Path,
    source: &Path,
    app: &str,
    file: &Path,
    upgrade: &mut Option<CatalogUpgrade>,
    findings: &mut Vec<Finding>,
) {
    let Some(upgrade) = upgrade.as_mut() else {
        return;
    };
    if let Some(profile) = upgrade.security_profile.as_deref()
        && !matches!(profile, "restricted" | "none")
    {
        findings.push(finding(
            file,
            format!("app {app}"),
            format!(
                "e2e app {app:?} upgrade.security_profile must be restricted or none (got {profile:?})"
            ),
        ));
    }
    let from_values_was_empty = upgrade.from_values.is_empty();
    let mut normalized = Vec::with_capacity(upgrade.from_values.len());
    for path in &upgrade.from_values {
        match paths::normalize_relative(path) {
            Ok(path) => normalized.push(path),
            Err(error) => findings.push(finding(
                file,
                format!("app {app}"),
                format!(
                    "e2e app {app:?} upgrade.from_values entry {} is invalid: {error}",
                    path.display()
                ),
            )),
        }
    }
    upgrade.from_values = normalized;
    if upgrade.enabled && from_values_was_empty {
        findings.push(finding(
            file,
            format!("app {app}"),
            format!(
                "e2e app {app:?} upgrade is enabled but from_values is empty; the upgrade test requires at least one from_values file"
            ),
        ));
    }
    for path in &upgrade.from_values {
        let resolved = source.join(path);
        if !root.join(&resolved).is_file() {
            findings.push(
                Finding::new(
                    STAGE,
                    format!(
                        "e2e app {app:?} upgrade.from_values file {} does not exist",
                        resolved.display()
                    ),
                )
                .with_subject(format!("app {app}"))
                .with_path(resolved),
            );
        }
    }
}

fn validate_requires(e2e_file: &Path, entries: &[CatalogEntry], findings: &mut Vec<Finding>) {
    let opted_in: BTreeSet<&str> = entries
        .iter()
        .filter(|entry| entry.e2e.is_some())
        .map(|entry| entry.name.as_str())
        .collect();
    for entry in entries {
        let Some(e2e) = &entry.e2e else {
            continue;
        };
        let relative_file = normalize_lexically(&entry.source.join(e2e_file));
        for required in &e2e.requires {
            if !opted_in.contains(required.as_str()) {
                findings.push(finding(
                    &relative_file,
                    format!("app {}", entry.name),
                    format!(
                        "e2e app {:?} requires {required:?}, which is not opted in by any chart-local e2e entry (declared in {})",
                        entry.name,
                        relative_file.display()
                    ),
                ));
            }
        }
    }
}

fn validate_kustomize_upgrades(
    root: &Path,
    e2e_file: &Path,
    entries: &[CatalogEntry],
    findings: &mut Vec<Finding>,
) {
    for entry in entries {
        let has_upgrade = entry.e2e.as_ref().is_some_and(|e2e| e2e.upgrade.is_some());
        if has_upgrade && is_kustomize_source(root, &entry.source) {
            let relative_file = normalize_lexically(&entry.source.join(e2e_file));
            findings.push(finding(
                &relative_file,
                format!("app {}", entry.name),
                format!(
                    "e2e app {:?} uses a Kustomize source; upgrade tests require Helm",
                    entry.name
                ),
            ));
        }
    }
}

fn validate_worktree_files(
    root: &Path,
    active_paths: &BTreeSet<PathBuf>,
    findings: &mut Vec<Finding>,
) {
    let files = match worktree::discover_files(root) {
        Ok(files) => files,
        Err(error) => {
            findings.push(Finding::new(
                STAGE,
                format!("failed to discover chart-local e2e files: {error}"),
            ));
            return;
        }
    };
    for relative in files {
        if local_e2e_source_dir(&relative).is_none() || active_paths.contains(&relative) {
            continue;
        }
        let absolute = root.join(&relative);
        let source_text = match fs::read_to_string(&absolute) {
            Ok(source_text) => source_text,
            Err(error) => {
                findings.push(finding(
                    &relative,
                    format!("e2e {}", relative.display()),
                    format!("failed to read chart-local e2e metadata: {error}"),
                ));
                continue;
            }
        };
        if let Err(error) = yaml_serde::from_str::<E2eFile>(&source_text) {
            findings.push(finding(
                &relative,
                format!("e2e {}", relative.display()),
                format!("failed to parse chart-local e2e metadata: {error}"),
            ));
        }
    }
}

fn local_e2e_source_dir(path: &Path) -> Option<PathBuf> {
    let components: Vec<Component<'_>> = path.components().collect();
    let len = components.len();
    if len < 2
        || components[len - 2].as_os_str() != "tests"
        || components[len - 1].as_os_str() != "e2e.yaml"
    {
        return None;
    }
    let mut source = PathBuf::new();
    for component in &components[..len - 2] {
        match component {
            Component::Normal(part) => source.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(source)
}

fn is_clean_relative_path(path: &Path) -> bool {
    let normalized = normalize_lexically(path);
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && normalized.as_os_str() == path.as_os_str()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn is_kustomize_source(root: &Path, source: &Path) -> bool {
    let source_path = root.join(source);
    !source_path.join("Chart.yaml").is_file()
        && (source_path.join("kustomization.yaml").is_file()
            || source_path.join("kustomization.yml").is_file())
}

fn finding(path: &Path, subject: String, message: String) -> Finding {
    Finding::new(STAGE, message)
        .with_subject(subject)
        .with_path(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::load_local_e2e_metadata;
    use crate::catalog::{Catalog, CatalogEntry};

    fn entry(name: &str, source: &str) -> CatalogEntry {
        CatalogEntry {
            name: name.to_owned(),
            project: Some("proj".to_owned()),
            namespace: "ns".to_owned(),
            source: PathBuf::from(source),
            helm_value_files: Vec::new(),
            e2e: None,
        }
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    #[test]
    fn loads_active_metadata_for_shared_source_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "vector/tests/e2e.yaml",
            r"
applications:
  vector-agent:
    probe: true
    requires:
      - vector-aggregator
  vector-aggregator: {}
",
        );
        let mut entries = vec![
            entry("vector-agent", "vector"),
            entry("vector-aggregator", "vector"),
        ];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert!(findings.is_empty(), "{findings:?}");
        assert!(entries[0].e2e.as_ref().is_some_and(|e2e| e2e.probe));
        assert!(entries[1].e2e.as_ref().is_some_and(|e2e| !e2e.probe));
        assert_eq!(
            entries[0].e2e.as_ref().expect("agent").requires,
            vec!["vector-aggregator".to_owned()]
        );
    }

    #[test]
    fn unknown_application_key_in_active_file_is_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha: {}\n  ghost: {}\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("unknown application"));
        assert!(findings[0].message.contains("ghost"));
        assert_eq!(
            findings[0].path,
            Some(PathBuf::from("alpha/tests/e2e.yaml"))
        );
        assert!(entries[0].e2e.is_some());
    }

    #[test]
    fn missing_files_and_missing_keys_opt_out_without_findings() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(root, "alpha/tests/e2e.yaml", "applications:\n  beta: {}\n");
        let mut entries = vec![
            entry("alpha", "alpha"),
            entry("beta", "alpha"),
            entry("gamma", "gamma"),
        ];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert!(findings.is_empty(), "{findings:?}");
        assert!(entries[0].e2e.is_none());
        assert!(entries[1].e2e.is_some());
        assert!(entries[2].e2e.is_none());
    }

    #[test]
    fn validates_dormant_files_schema_only_and_active_files_strictly() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(root, "alpha/tests/e2e.yaml", "applications:\n  alpha: {}\n");
        write(
            root,
            "zigbee2mqtt/tests/e2e.yaml",
            "applications:\n  zigbee2mqtt: {}\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert!(findings.is_empty(), "{findings:?}");

        write(
            root,
            "zigbee2mqtt/tests/e2e.yaml",
            "applications:\n  zigbee2mqtt:\n    unknown_field: true\n",
        );
        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    unknown_field: true\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.path.as_deref() == Some(Path::new("alpha/tests/e2e.yaml")))
        );
        assert!(findings.iter().any(|finding| {
            finding.path.as_deref() == Some(Path::new("zigbee2mqtt/tests/e2e.yaml"))
        }));
        assert!(
            findings
                .iter()
                .all(|finding| finding.message.contains("unknown field"))
        );
    }

    #[test]
    fn rejects_invalid_extra_manifests() {
        for path in [
            "../../etc/passwd",
            "/etc/passwd",
            "./relative.yaml",
            "",
            "a/../b.yaml",
        ] {
            let directory = tempfile::tempdir().expect("tempdir");
            let root = directory.path();
            write(
                root,
                "alpha/tests/e2e.yaml",
                &format!("applications:\n  alpha:\n    extra_manifests:\n      - '{path}'\n"),
            );
            let mut entries = vec![entry("alpha", "alpha")];
            let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
            assert_eq!(findings.len(), 1, "{path:?}: {findings:?}");
            assert!(findings[0].message.contains("extra_manifests"));
        }

        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    extra_manifests:\n      - argo-cd/manifests/extra.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        assert_eq!(
            load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries),
            Vec::new()
        );
    }

    #[test]
    fn normalizes_upgrade_values_and_rejects_escaping_paths() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(root, "alpha/values-old.yaml", "image: old\n");
        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      from_values:\n        - ./values-old.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(
            entries[0]
                .e2e
                .as_ref()
                .and_then(|e2e| e2e.upgrade.as_ref())
                .expect("upgrade")
                .from_values,
            vec![PathBuf::from("values-old.yaml")]
        );

        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      from_values:\n        - ../outside.yaml\n        - /abs/outside.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(
            findings
                .iter()
                .all(|finding| finding.message.contains("upgrade.from_values"))
        );
        assert!(
            entries[0]
                .e2e
                .as_ref()
                .and_then(|e2e| e2e.upgrade.as_ref())
                .is_some_and(|upgrade| upgrade.from_values.is_empty())
        );
    }

    #[test]
    fn rejects_requires_that_are_not_opted_in() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    requires:\n      - beta\n",
        );
        let mut entries = vec![entry("alpha", "alpha"), entry("beta", "beta")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("requires"));
        assert!(findings[0].message.contains("beta"));
        assert!(findings[0].message.contains("alpha/tests/e2e.yaml"));
        assert!(!findings[0].message.contains(&root.display().to_string()));

        write(root, "beta/tests/e2e.yaml", "applications:\n  beta: {}\n");
        let mut entries = vec![entry("alpha", "alpha"), entry("beta", "beta")];
        assert_eq!(
            load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries),
            Vec::new()
        );
    }

    #[test]
    fn rejects_kustomize_upgrade_blocks() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "helm/Chart.yaml",
            "apiVersion: v2\nname: helm\nversion: 0.1.0\n",
        );
        write(
            root,
            "kustomized/kustomization.yaml",
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        );
        for (source, app) in [("helm", "helm-app"), ("kustomized", "kustomized-app")] {
            write(root, &format!("{source}/values-old.yaml"), "image: old\n");
            write(
                root,
                &format!("{source}/tests/e2e.yaml"),
                &format!(
                    "applications:\n  {app}:\n    upgrade:\n      from_values:\n        - values-old.yaml\n"
                ),
            );
        }
        let mut entries = vec![
            entry("helm-app", "helm"),
            entry("kustomized-app", "kustomized"),
        ];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].subject.as_deref(), Some("app kustomized-app"));
        assert!(findings[0].message.contains("Kustomize source"));
        assert!(findings[0].message.contains("upgrade tests require Helm"));
    }

    #[test]
    fn validates_upgrade_profiles_enabled_from_values_and_missing_files() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(root, "alpha/values-old.yaml", "image: old\n");

        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      security_profile: bogus-profile\n      from_values:\n        - values-old.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("upgrade.security_profile"));
        assert!(findings[0].message.contains("restricted or none"));
        assert!(findings[0].message.contains("bogus-profile"));

        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      enabled: true\n      from_values: []\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("from_values is empty"));
        assert!(findings[0].message.contains("requires at least one"));

        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      enabled: false\n      from_values:\n        - missing-old.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        let findings = load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(
            findings[0].path,
            Some(PathBuf::from("alpha/missing-old.yaml"))
        );
        assert!(findings[0].message.contains("upgrade.from_values file"));
        assert!(findings[0].message.contains("does not exist"));

        write(
            root,
            "alpha/tests/e2e.yaml",
            "applications:\n  alpha:\n    upgrade:\n      enabled: false\n      security_profile: none\n      from_values:\n        - values-old.yaml\n",
        );
        let mut entries = vec![entry("alpha", "alpha")];
        assert_eq!(
            load_local_e2e_metadata(root, Path::new("tests/e2e.yaml"), &mut entries),
            Vec::new()
        );
    }

    #[test]
    fn validates_the_real_repository_metadata_and_dormant_files() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let apps = root.join("apps/values.yaml");
        if !apps.is_file() {
            return;
        }
        let catalog = Catalog::load(&apps).expect("catalogue loads");
        let mut entries = catalog.expand().expect("catalogue expands");
        let findings = load_local_e2e_metadata(&root, Path::new("tests/e2e.yaml"), &mut entries);
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(
            entries.iter().filter(|entry| entry.e2e.is_some()).count(),
            17
        );
        let probes: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.e2e.as_ref().is_some_and(|metadata| metadata.probe))
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            probes,
            vec![
                "grafana",
                "magistr",
                "mosquitto",
                "spegel",
                "stalwart",
                "vector-agent"
            ]
        );
        let vector_agent = entries
            .iter()
            .find(|entry| entry.name == "vector-agent")
            .expect("vector-agent");
        let vector_aggregator = entries
            .iter()
            .find(|entry| entry.name == "vector-aggregator")
            .expect("vector-aggregator");
        assert!(vector_agent.e2e.as_ref().is_some_and(|e2e| e2e.probe));
        assert!(vector_aggregator.e2e.as_ref().is_some_and(|e2e| !e2e.probe));
        let stalwart = entries
            .iter()
            .find(|entry| entry.name == "stalwart")
            .expect("stalwart");
        let upgrade = stalwart
            .e2e
            .as_ref()
            .and_then(|e2e| e2e.upgrade.as_ref())
            .expect("stalwart upgrade");
        assert!(upgrade.enabled);
        assert_eq!(
            upgrade.from_values,
            vec![PathBuf::from("values-upgrade-from.yaml")]
        );
        assert!(root.join("zigbee2mqtt/tests/e2e.yaml").is_file());
    }
}
