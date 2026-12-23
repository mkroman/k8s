//! Change set build tests.

use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use semver::Version;
use tempfile::TempDir;

use super::{BuildOptions, UpdateSpec, Upstream};
use crate::catalog::{Catalog, Component};
use crate::changeset::{self, ChangeSet, ChangeSetError, FileChange, Unit, target_marker};
use crate::digest;
use crate::error::{CoreError, Result};
use crate::lock::{DigestKind, LOCK_FORMAT, Lock};
use crate::release::{CommitInfo, ReleaseNote};

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const COMPONENT: &str = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
references = ["demo/kustomization.yaml"]
source = { kind = "release-asset", asset = "demo.yaml" }
"#;

fn component(text: &str) -> Component {
    let catalog: Catalog = toml::from_str(text).expect("catalog parses");
    catalog.components[0].clone()
}

fn lock(file: &str, version: &str, digest: &str, size: u64) -> Lock {
    Lock {
        format: LOCK_FORMAT,
        tool_version: "0.1.0".to_owned(),
        name: "demo".to_owned(),
        version: version.to_owned(),
        tag: format!("v{version}"),
        commit: "a".repeat(40),
        verified: true,
        digest: digest.to_owned(),
        digest_kind: DigestKind::Asset,
        source_ref: "release-asset:1".to_owned(),
        file: file.to_owned(),
        size,
        hold: false,
    }
}

fn commit() -> CommitInfo {
    CommitInfo {
        sha: "c".repeat(40),
        verified: true,
        committed_at: Timestamp::now(),
    }
}

fn upstream<'a>(version: &'a Version, commit: &'a CommitInfo, bytes: &'a [u8]) -> Upstream<'a> {
    Upstream {
        version,
        tag: "v1.1.0",
        commit,
        digest: format!("sha256:{}", digest::sha256_hex(bytes)),
        digest_kind: DigestKind::Asset,
        source_ref: "release-asset:2".to_owned(),
        bytes,
        release_url: None,
        notes: &[],
        rendered_notes: &[],
    }
}

fn options(allow_crd_removal: bool) -> BuildOptions<'static> {
    BuildOptions {
        tool_version: "0.1.0",
        lock_dir: "revendor/locks",
        base: BASE,
        allow_crd_removal,
    }
}

fn demo_root() -> TempDir {
    let directory = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(directory.path().join("demo/manifests")).expect("dirs");
    directory
}

fn build_for(
    root: &Path,
    component: &Component,
    previous: &Lock,
    bytes: &[u8],
    options: &BuildOptions<'_>,
) -> Result<ChangeSet> {
    let version: Version = "1.1.0".parse().expect("version");
    let commit = commit();
    let upstream = upstream(&version, &commit, bytes);
    super::build(root, component, Some(previous), &upstream, options)
}

#[test]
fn rewrites_inline_version_pins() {
    // The fixture is a catalog template; `{version}` is not a format argument.
    #[allow(clippy::literal_string_with_formatting_args)]
    let text = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
source = { kind = "release-asset", asset = "demo.yaml" }

[[components.edits]]
path = "demo/pins.yaml"
find = "app.kubernetes.io/version: {current_version}"
replace = "app.kubernetes.io/version: {version}"
count = 2

[[components.edits]]
path = "demo/pins.yaml"
find = "admission-webhook:v{current_version}"
replace = "admission-webhook:v{version}"
count = 1
"#;
    let component = component(text);
    let directory = demo_root();
    let root = directory.path();
    std::fs::write(
        root.join("demo/manifests/demo-v1.0.0.yaml"),
        b"kind: Service\n",
    )
    .expect("write");
    std::fs::write(
        root.join("demo/pins.yaml"),
        b"app.kubernetes.io/version: 1.0.0\napp.kubernetes.io/version: 1.0.0\nimage: example/admission-webhook:v1.0.0\n",
    )
    .expect("pins");
    let previous = lock(
        "demo/manifests/demo-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", "b".repeat(64)),
        16,
    );
    let bytes = b"kind: Service\n";
    let changeset = build_for(root, &component, &previous, bytes, &options(false)).expect("build");
    changeset::apply(root, &changeset).expect("apply");
    let pins = std::fs::read_to_string(root.join("demo/pins.yaml")).expect("pins");
    assert!(
        pins.contains("app.kubernetes.io/version: 1.1.0"),
        "expected the inline version pin to be updated: {pins}"
    );
    assert!(
        pins.contains("admission-webhook:v1.1.0"),
        "expected the image tag pin to be updated: {pins}"
    );
    assert!(
        !pins.contains("1.0.0"),
        "the old version must be gone after rewriting pins: {pins}"
    );
    assert_eq!(changeset.updates[0].edits.len(), 2);
    assert_eq!(changeset.updates[0].edits[0].path, "demo/pins.yaml");
    assert_eq!(changeset.updates[0].edits[0].count, 2);
    assert!(
        changeset.pr_body.contains("Edited files"),
        "PR body should list edited files: {}",
        changeset.pr_body
    );
    assert!(
        changeset
            .pr_body
            .contains("`demo/pins.yaml` (2 occurrences)"),
        "PR body should list the edited file, count and values: {}",
        changeset.pr_body
    );
    assert!(
        changeset
            .pr_body
            .contains("`admission-webhook:v1.0.0` → `admission-webhook:v1.1.0`"),
        "PR body should render the replaced values: {}",
        changeset.pr_body
    );
}

#[test]
fn refuses_crd_removals_without_an_override() {
    let directory = demo_root();
    let root = directory.path();
    let old = b"kind: CustomResourceDefinition\nmetadata:\n  name: demo.example.com\n---\nkind: Service\n";
    std::fs::write(root.join("demo/manifests/demo-v1.0.0.yaml"), old).expect("write");
    std::fs::write(
        root.join("demo/kustomization.yaml"),
        b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
    )
    .expect("reference");
    let previous = lock(
        "demo/manifests/demo-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", digest::sha256_hex(old)),
        old.len() as u64,
    );
    let bytes = b"kind: Service\n";
    let refused = build_for(
        root,
        &component(COMPONENT),
        &previous,
        bytes,
        &options(false),
    );
    let error = refused.expect_err("CRD removal is refused");
    assert_eq!(
        error.to_string(),
        "refused demo: the new release removes CRDs (demo.example.com); pass --allow-crd-removal if the stored resources are safe to lose"
    );
    assert!(
        matches!(
            &error,
            CoreError::ChangeSet(ChangeSetError::CrdsRemoved { .. })
        ),
        "expected a CRD-removal refusal, got {error:?}"
    );
    let allowed = build_for(
        root,
        &component(COMPONENT),
        &previous,
        bytes,
        &options(true),
    )
    .expect("override allows the removal");
    assert_eq!(
        allowed.updates[0].summary.crds_removed,
        vec!["demo.example.com"]
    );
}

#[test]
fn builds_and_applies_a_change_set() {
    let directory = demo_root();
    let root = directory.path();
    std::fs::write(
        root.join("demo/manifests/demo-v1.0.0.yaml"),
        b"kind: Deployment\nmetadata:\n  name: demo\n",
    )
    .expect("write");
    std::fs::write(
        root.join("demo/kustomization.yaml"),
        b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
    )
    .expect("write");
    let previous = lock(
        "demo/manifests/demo-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", "b".repeat(64)),
        10,
    );
    let bytes = b"kind: Deployment\nmetadata:\n  name: demo\n  labels:\n    version: 1.1.0\n";
    let changeset = build_for(
        root,
        &component(COMPONENT),
        &previous,
        bytes,
        &options(false),
    )
    .expect("build");
    assert_eq!(changeset.commit_title, "demo: Update to v1.1.0");
    let json = serde_json::to_string(&changeset).expect("json");
    let decoded: ChangeSet = serde_json::from_str(&json).expect("json");
    changeset::apply(root, &decoded).expect("apply");
    assert!(
        root.join("demo/manifests/demo-v1.1.0.yaml").exists(),
        "the new vendored file should be written"
    );
    assert!(
        !root.join("demo/manifests/demo-v1.0.0.yaml").exists(),
        "the previous vendored file should be deleted"
    );
    let reference = std::fs::read_to_string(root.join("demo/kustomization.yaml")).expect("read");
    assert!(
        reference.contains("demo-v1.1.0.yaml"),
        "the reference should point at the new file: {reference}"
    );
    assert!(
        root.join("revendor/locks/demo.toml").exists(),
        "the lock file should be written"
    );
}

#[test]
fn composes_group_updates_against_one_base() {
    #[allow(clippy::literal_string_with_formatting_args)]
    let text = r#"
[[components]]
name = "alpha"
repository = "example/alpha"
file = "alpha/manifests/alpha-v{version}.yaml"
references = ["stack/kustomization.yaml"]
validate = ["validate:yaml", "lint:yaml"]
source = { kind = "release-asset", asset = "alpha.yaml" }

[[components]]
name = "beta"
repository = "example/beta"
file = "beta/manifests/beta-v{version}.yaml"
references = ["stack/kustomization.yaml"]
validate = ["lint:yaml"]
source = { kind = "release-asset", asset = "beta.yaml" }
"#;
    let catalog: Catalog = toml::from_str(text).expect("catalog parses");
    let alpha = catalog.component("alpha").expect("alpha").clone();
    let beta = catalog.component("beta").expect("beta").clone();
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    std::fs::create_dir_all(root.join("alpha/manifests")).expect("dirs");
    std::fs::create_dir_all(root.join("beta/manifests")).expect("dirs");
    std::fs::create_dir_all(root.join("stack")).expect("dirs");
    std::fs::write(
        root.join("alpha/manifests/alpha-v1.0.0.yaml"),
        b"kind: Deployment\nmetadata:\n  name: alpha\n",
    )
    .expect("alpha");
    std::fs::write(
        root.join("beta/manifests/beta-v1.0.0.yaml"),
        b"kind: Deployment\nmetadata:\n  name: beta\n",
    )
    .expect("beta");
    std::fs::write(
        root.join("stack/kustomization.yaml"),
        b"resources:\n  - ../alpha/manifests/alpha-v1.0.0.yaml\n  - ../beta/manifests/beta-v1.0.0.yaml\n",
    )
    .expect("kustomization");

    let mut alpha_lock = lock(
        "alpha/manifests/alpha-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", "a".repeat(64)),
        1,
    );
    alpha_lock.name = "alpha".to_owned();
    let mut beta_lock = lock(
        "beta/manifests/beta-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", "b".repeat(64)),
        1,
    );
    beta_lock.name = "beta".to_owned();

    let version: Version = "1.1.0".parse().expect("version");
    let commit = commit();
    let alpha_bytes =
        b"kind: Deployment\nmetadata:\n  name: alpha\n  labels:\n    version: 1.1.0\n";
    let beta_bytes = b"kind: Deployment\nmetadata:\n  name: beta\n  labels:\n    version: 1.1.0\n";
    let alpha_upstream = upstream(&version, &commit, alpha_bytes);
    let beta_upstream = upstream(&version, &commit, beta_bytes);
    let specs = [
        UpdateSpec {
            component: &alpha,
            previous: Some(&alpha_lock),
            upstream: alpha_upstream,
        },
        UpdateSpec {
            component: &beta,
            previous: Some(&beta_lock),
            upstream: beta_upstream,
        },
    ];
    let changeset = super::build_unit(root, Unit::group("stack"), &specs, &options(false))
        .expect("group build");
    assert_eq!(changeset.commit_title, "stack: Update to v1.1.0");
    assert_eq!(changeset.updates.len(), 2);
    let paths: Vec<&str> = changeset.files.iter().map(FileChange::path).collect();
    let unique: BTreeSet<&str> = paths.iter().copied().collect();
    assert_eq!(paths.len(), unique.len(), "one final operation per path");
    let kustomization = changeset
        .files
        .iter()
        .find(|change| change.path() == "stack/kustomization.yaml")
        .expect("shared reference updated");
    let text = String::from_utf8(kustomization.decode().expect("decode")).expect("utf-8");
    assert!(text.contains("alpha-v1.1.0.yaml"));
    assert!(text.contains("beta-v1.1.0.yaml"));
    assert!(changeset.pr_body.contains("alpha"));
    assert!(changeset.pr_body.contains("beta"));
    let marker = target_marker(&changeset.unit, [("beta", "1.1.0"), ("alpha", "1.1.0")]);
    assert!(changeset.pr_body.contains(&marker));
    assert_eq!(changeset.pr_body.matches("mise run lint:yaml").count(), 1);
    changeset::apply(root, &changeset).expect("apply");
    assert!(root.join("alpha/manifests/alpha-v1.1.0.yaml").exists());
    assert!(root.join("beta/manifests/beta-v1.1.0.yaml").exists());
    assert!(root.join("revendor/locks/alpha.toml").exists());
    assert!(root.join("revendor/locks/beta.toml").exists());
}

#[test]
fn renders_content_unchanged_and_unverified_warning() {
    let directory = demo_root();
    let root = directory.path();
    let bytes = b"kind: Service\n";
    std::fs::write(root.join("demo/manifests/demo-v1.0.0.yaml"), bytes).expect("write");
    std::fs::write(
        root.join("demo/kustomization.yaml"),
        b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
    )
    .expect("reference");
    let previous = lock(
        "demo/manifests/demo-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", digest::sha256_hex(bytes)),
        bytes.len() as u64,
    );
    let version: Version = "1.1.0".parse().expect("version");
    let mut commit = commit();
    commit.verified = false;
    let upstream = upstream(&version, &commit, bytes);
    let changeset = super::build(
        root,
        &component(COMPONENT),
        Some(&previous),
        &upstream,
        &options(false),
    )
    .expect("build");
    assert!(
        changeset
            .pr_body
            .contains("Content unchanged (versioned path updated only)"),
        "PR body should explain that only the path changed: {}",
        changeset.pr_body
    );
    assert!(
        changeset
            .pr_body
            .contains("GitHub does not report this commit as verified"),
        "PR body should warn about an unverified commit: {}",
        changeset.pr_body
    );
}

#[test]
fn renders_single_release_note_without_duplicate_heading() {
    let directory = demo_root();
    let root = directory.path();
    std::fs::write(
        root.join("demo/manifests/demo-v1.0.0.yaml"),
        b"kind: Service\n",
    )
    .expect("write");
    std::fs::write(
        root.join("demo/kustomization.yaml"),
        b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
    )
    .expect("reference");
    let previous = lock(
        "demo/manifests/demo-v1.0.0.yaml",
        "1.0.0",
        &format!("sha256:{}", "b".repeat(64)),
        16,
    );
    let bytes = b"kind: Service\nmetadata:\n  name: demo\n";
    let version: Version = "1.1.0".parse().expect("version");
    let commit = commit();
    let note = ReleaseNote {
        version: "1.1.0".to_owned(),
        tag: "v1.1.0".to_owned(),
        url: "https://example.test/releases/v1.1.0".to_owned(),
        body: Some("Notes".to_owned()),
    };
    let rendered = [Some("Release note body.".to_owned())];
    let release_upstream = Upstream {
        notes: std::slice::from_ref(&note),
        rendered_notes: &rendered,
        ..upstream(&version, &commit, bytes)
    };
    let changeset = super::build(
        root,
        &component(COMPONENT),
        Some(&previous),
        &release_upstream,
        &options(false),
    )
    .expect("build");
    assert!(changeset.pr_body.contains("### Release notes"));
    assert!(changeset.pr_body.contains("Release note body."));
    assert!(
        changeset
            .pr_body
            .contains("Release: [1.1.0](https://example.test/releases/v1.1.0)")
    );
    assert!(
        !changeset.pr_body.contains("#### [1.1.0]"),
        "single release notes should not repeat a heading: {}",
        changeset.pr_body
    );
}
