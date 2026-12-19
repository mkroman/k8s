//! The offline check entry point and lock-to-component matching.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

use super::CheckIssue;
use super::component;
use crate::catalog::Catalog;
use crate::error::{CoreError, Result};
use crate::lock::Lock;
use crate::path;

/// Checks the catalog, all locks, their files, references and owned globs.
///
/// # Errors
///
/// Returns [`CoreError`] when the lock directory cannot be read or resolved, or
/// when an owned glob cannot be evaluated.
pub fn check(root: &Path, catalog: &Catalog) -> Result<Vec<CheckIssue>> {
    let mut issues = Vec::new();
    let lock_dir = path::safe_join(root, &catalog.settings.lock_dir)?;
    let mut locks: BTreeMap<String, Lock> = BTreeMap::new();

    match std::fs::read_dir(&lock_dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|source| CoreError::Read {
                    path: lock_dir.clone(),
                    source,
                })?;
                let path = entry.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("toml") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    issues.push(CheckIssue::new(
                        None,
                        format!("lock {} has no usable stem", path.display()),
                    ));
                    continue;
                };
                match Lock::load(&path, stem) {
                    Ok(lock) => {
                        locks.insert(stem.to_owned(), lock);
                    }
                    Err(error) => issues.push(CheckIssue::new(Some(stem), error.to_string())),
                }
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if !catalog.components.is_empty() {
                issues.push(CheckIssue::new(
                    None,
                    format!(
                        "lock directory {} does not exist",
                        catalog.settings.lock_dir
                    ),
                ));
            }
        }
        Err(source) => {
            return Err(CoreError::Read {
                path: lock_dir,
                source,
            });
        }
    }

    let components: BTreeSet<&str> = catalog
        .components
        .iter()
        .map(|component| component.name.as_str())
        .collect();
    for name in locks.keys() {
        if !components.contains(name.as_str()) {
            issues.push(CheckIssue::new(
                Some(name),
                "lock has no matching catalog component",
            ));
        }
    }

    for component in &catalog.components {
        match locks.get(&component.name) {
            Some(lock) => component::check_component(root, component, lock, &mut issues)?,
            None => issues.push(CheckIssue::new(
                Some(&component.name),
                format!(
                    "no lock at {}; run `revendor adopt {} --to <version>`",
                    Lock::path_for(&catalog.settings.lock_dir, &component.name),
                    component.name
                ),
            )),
        }
    }

    Ok(issues)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use crate::catalog::{Catalog, Component, Managers, Settings};
    use crate::digest;
    use crate::error::CoreError;
    use crate::lock::{DigestKind, LOCK_FORMAT, Lock};

    fn component() -> Component {
        let text = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
references = ["demo/kustomization.yaml"]
owned = ["demo/manifests/demo-v*.yaml"]
source = { kind = "release-asset", asset = "demo.yaml" }
"#;
        let catalog: Catalog = toml::from_str(text).expect("catalog parses");
        catalog.components[0].clone()
    }

    fn set_up() -> (TempDir, Lock) {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir_all(root.join("demo/manifests")).expect("dirs");
        std::fs::write(
            root.join("demo/manifests/demo-v1.0.0.yaml"),
            b"kind: Service\n",
        )
        .expect("file");
        std::fs::write(
            root.join("demo/kustomization.yaml"),
            b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
        )
        .expect("reference");
        std::fs::create_dir_all(root.join("revendor/locks")).expect("locks");
        let bytes = b"kind: Service\n";
        let lock = Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: "1.0.0".to_owned(),
            tag: "v1.0.0".to_owned(),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", digest::sha256_hex(bytes)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: "demo/manifests/demo-v1.0.0.yaml".to_owned(),
            size: bytes.len() as u64,
            hold: false,
        };
        std::fs::write(
            root.join("revendor/locks/demo.toml"),
            lock.to_toml().expect("lock"),
        )
        .expect("write lock");
        (directory, lock)
    }

    fn catalog() -> Catalog {
        Catalog {
            settings: Settings::default(),
            components: vec![component()],
            groups: Vec::new(),
            managers: Managers::default(),
            declarations: Vec::new(),
        }
    }

    #[test]
    fn accepts_a_consistent_tree() {
        let (directory, _lock) = set_up();
        let issues = super::check(directory.path(), &catalog()).expect("check");
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn checks_the_repository_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let catalog = Catalog::load(&root, "revendor/catalog.toml").expect("catalog loads");
        let issues = super::check(&root, &catalog).expect("check runs");
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn reports_a_hash_mismatch_and_stray_file() {
        let (directory, _lock) = set_up();
        std::fs::write(
            directory.path().join("demo/manifests/demo-v1.0.0.yaml"),
            b"kind: ConfigMap\n",
        )
        .expect("file");
        std::fs::write(
            directory.path().join("demo/manifests/demo-v0.9.0.yaml"),
            b"kind: Service\n",
        )
        .expect("stray");
        let issues = super::check(directory.path(), &catalog()).expect("check");
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("hashes to")),
            "expected a digest mismatch issue: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("is not the locked file")),
            "expected a stray-file issue: {issues:?}"
        );
    }

    #[test]
    fn declaration_only_catalog_allows_missing_lock_directory() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut catalog = catalog();
        catalog.components.clear();
        let issues = super::check(directory.path(), &catalog).expect("check");
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn declaration_only_catalog_validates_existing_lock_files() {
        let (directory, _lock) = set_up();
        let mut catalog = catalog();
        catalog.components.clear();
        let issues = super::check(directory.path(), &catalog).expect("check");
        assert!(
            issues.iter().any(|issue| {
                issue.component.as_deref() == Some("demo")
                    && issue.message.contains("no matching catalog component")
            }),
            "expected an orphan-lock issue: {issues:?}"
        );

        std::fs::write(
            directory.path().join("revendor/locks/broken.toml"),
            "not toml [[[",
        )
        .expect("malformed lock");
        let issues = super::check(directory.path(), &catalog).expect("check");
        assert!(
            issues
                .iter()
                .any(|issue| issue.component.as_deref() == Some("broken")),
            "expected a malformed-lock issue: {issues:?}"
        );
    }

    #[test]
    fn rejects_an_invalid_owned_glob_with_a_typed_error() {
        let (directory, _lock) = set_up();
        let mut catalog = catalog();
        catalog.components[0].owned = vec!["demo/[bad".to_owned()];
        let error = super::check(directory.path(), &catalog).expect_err("invalid owned glob");
        assert!(
            matches!(error, CoreError::InvalidGlob { .. }),
            "expected an invalid glob error, got {error:?}"
        );
    }
}
