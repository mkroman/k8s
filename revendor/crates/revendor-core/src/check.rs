//! Offline consistency checks between the catalog, locks, and worktree.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;

use crate::catalog::{Catalog, Component, Edit};
use crate::error::{CoreError, Result};
use crate::lock::{DigestKind, Lock};
use crate::util::{basename, git_blob_sha1, glob_match, read_text, safe_join, sha256_hex};

/// One problem found by `revendor check`.
#[derive(Debug, Clone)]
pub struct CheckIssue {
    /// Component the issue belongs to, when known.
    pub component: Option<String>,
    /// Human-readable explanation.
    pub message: String,
}

impl CheckIssue {
    fn new(component: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            component: component.map(ToOwned::to_owned),
            message: message.into(),
        }
    }
}

/// Checks the catalog, all locks, their files, references and owned globs.
pub fn check(root: &Path, catalog: &Catalog) -> Result<Vec<CheckIssue>> {
    let mut issues = Vec::new();
    let lock_dir = safe_join(root, &catalog.settings.lock_dir)?;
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            issues.push(CheckIssue::new(
                None,
                format!(
                    "lock directory {} does not exist",
                    catalog.settings.lock_dir
                ),
            ));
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
            Some(lock) => check_component(root, component, lock, &mut issues),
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

fn check_component(root: &Path, component: &Component, lock: &Lock, issues: &mut Vec<CheckIssue>) {
    let name = component.name.as_str();
    let Ok(expected_file) = component.file_for(&lock.version) else {
        issues.push(CheckIssue::new(
            Some(name),
            "file template cannot be rendered",
        ));
        return;
    };
    if lock.file != expected_file {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "lock records {} but the catalog renders {expected_file}",
                lock.file
            ),
        ));
    }
    let expected_tag = format!("{}{}", component.tag_prefix, lock.version);
    if lock.tag != expected_tag {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "lock records tag {} but the catalog expects {expected_tag}",
                lock.tag
            ),
        ));
    }
    let source_kind_matches = match lock.digest_kind {
        DigestKind::Asset | DigestKind::Computed => lock.source_ref.starts_with("release-asset:"),
        DigestKind::GitBlob => lock.source_ref.starts_with("git-blob:"),
    };
    if !source_kind_matches {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "source {:?} does not match digest kind {:?}",
                lock.source_ref, lock.digest_kind
            ),
        ));
    }

    match read_bytes(root, &lock.file) {
        Ok(bytes) => {
            let digest = format!("sha256:{}", sha256_hex(&bytes));
            if digest != lock.digest {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} hashes to {digest}, lock records {}",
                        lock.file, lock.digest
                    ),
                ));
            }
            if bytes.len() as u64 != lock.size {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} is {} bytes, lock records {}",
                        lock.file,
                        bytes.len(),
                        lock.size
                    ),
                ));
            }
            if lock.digest_kind == DigestKind::GitBlob {
                let actual = git_blob_sha1(&bytes);
                if lock.source_ref.strip_prefix("git-blob:") != Some(actual.as_str()) {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!(
                            "{} has git blob {actual}, lock records {}",
                            lock.file, lock.source_ref
                        ),
                    ));
                }
            }
        }
        Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
    }

    let old_name = basename(&lock.file);
    for reference in &component.references {
        match read_text(root, reference) {
            Ok(content) => {
                let found = content.matches(old_name).count();
                if found != 1 {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!("{reference} contains {old_name:?} {found} times, expected once"),
                    ));
                }
            }
            Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
        }
    }

    for edit in &component.edits {
        check_edit(root, name, lock, edit, issues);
    }

    for pattern in &component.owned {
        match list_pattern(root, pattern) {
            Ok(files) => {
                for file in files {
                    if file != lock.file {
                        issues.push(CheckIssue::new(
                            Some(name),
                            format!("{file} matches {pattern:?} but is not the locked file"),
                        ));
                    }
                }
                if let Some((_, file_pattern)) = pattern.rsplit_once('/')
                    && !glob_match(file_pattern, basename(&lock.file))
                {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!("{} does not match the owned pattern {pattern}", lock.file),
                    ));
                }
            }
            Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
        }
    }
}

fn check_edit(root: &Path, name: &str, lock: &Lock, edit: &Edit, issues: &mut Vec<CheckIssue>) {
    let content = match read_text(root, &edit.path) {
        Ok(content) => content,
        Err(error) => {
            issues.push(CheckIssue::new(Some(name), error.to_string()));
            return;
        }
    };
    let Some(regex) = versioned_regex(&edit.find) else {
        issues.push(CheckIssue::new(
            Some(name),
            format!("edit pattern {:?} cannot be compiled", edit.find),
        ));
        return;
    };
    let mut found = 0;
    for capture in regex.captures_iter(&content) {
        found += 1;
        if let Some(version) = capture.name("version")
            && version.as_str() != lock.version
        {
            {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} has {} at version {}, lock records {}",
                        edit.path,
                        edit.find,
                        version.as_str(),
                        lock.version
                    ),
                ));
            }
        }
    }
    if found != edit.count {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "{} contains {} matches for {:?}, expected {}",
                edit.path, found, edit.find, edit.count
            ),
        ));
    }
    let expected = crate::util::render(&edit.replace, &lock.version, &lock.version);
    if content.matches(&expected).count() < edit.count {
        issues.push(CheckIssue::new(
            Some(name),
            format!("{} is missing {:?}", edit.path, expected),
        ));
    }
}

fn read_bytes(root: &Path, relative: &str) -> Result<Vec<u8>> {
    let path = safe_join(root, relative)?;
    std::fs::read(&path).map_err(|source| CoreError::Read { path, source })
}

fn versioned_regex(template: &str) -> Option<Regex> {
    let mut pattern = String::new();
    let mut rest = template;
    while let Some(index) = rest.find("{current_version}") {
        pattern.push_str(&regex::escape(&rest[..index]));
        pattern.push_str(r"(?P<version>[0-9]+\.[0-9]+\.[0-9]+)");
        rest = &rest[index + "{current_version}".len()..];
    }
    pattern.push_str(&regex::escape(rest));
    Regex::new(&pattern).ok()
}

fn list_pattern(root: &Path, pattern: &str) -> Result<Vec<String>> {
    let Some((directory, file_pattern)) = pattern.rsplit_once('/') else {
        return Ok(Vec::new());
    };
    let path = safe_join(root, directory)?;
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(CoreError::Read { path, source });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| CoreError::Read {
            path: path.clone(),
            source,
        })?;
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if glob_match(file_pattern, &name) {
            files.push(format!("{directory}/{name}"));
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, Component};
    use crate::lock::{DigestKind, LOCK_FORMAT};
    use crate::util::sha256_hex;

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

    fn set_up() -> (tempfile::TempDir, Lock) {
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
            digest: format!("sha256:{}", sha256_hex(bytes)),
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
            settings: crate::catalog::Settings::default(),
            components: vec![component()],
        }
    }

    #[test]
    fn accepts_a_consistent_tree() {
        let (directory, _lock) = set_up();
        let issues = check(directory.path(), &catalog()).expect("check");
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn checks_the_repository_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let catalog = Catalog::load(&root, "revendor/catalog.toml").expect("catalog loads");
        let issues = check(&root, &catalog).expect("check runs");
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
        let issues = check(directory.path(), &catalog()).expect("check");
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("hashes to"))
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("is not the locked file"))
        );
    }
}
