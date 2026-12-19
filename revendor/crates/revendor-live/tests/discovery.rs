//! Discovery integration tests over temporary repository fixtures.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use revendor_core::{
    Catalog, DEPENDENCY_LOCK_FORMAT, Declaration, DependencyArtifactLock, DependencyBump,
    DependencyLock, DependencyOccurrenceLock, DependencySource, Managers, OccurrenceLocator,
    PinPolicy, ProofConfig, Representation, Settings, WorkflowEnvLayout, WorkflowScope,
};
use revendor_live::adapters;
use revendor_live::discovery as live_discovery;
use revendor_live::{
    DependencySourceSpec, DiscoveredDependency, Discovery, DiscoveryError, ImageTag, ImageUpdate,
    WorkflowEnvLayout as EditWorkflowEnvLayout, WorkflowEnvScope, WorkflowImageEnvRequest,
};

fn digest(fill: char) -> String {
    format!("sha256:{}", fill.to_string().repeat(64))
}

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture directory");
    }
    fs::write(path, content).expect("write fixture file");
}

fn make_declaration(
    file: &str,
    path: &[&str],
    source: DependencySource,
    dependency: Option<&str>,
) -> Declaration {
    Declaration {
        file: file.to_owned(),
        path: path.iter().map(|segment| (*segment).to_owned()).collect(),
        source,
        requires_images: Vec::new(),
        proof: None,
        max_bump: None,
        min_age: None,
        ready_after: None,
        dependency: dependency.map(str::to_owned),
    }
}

fn make_catalog(managers: Managers, declarations: Vec<Declaration>) -> Catalog {
    Catalog {
        settings: Settings::default(),
        components: Vec::new(),
        groups: Vec::new(),
        managers,
        declarations,
    }
}

fn source_release(repository: &str, tag: &str) -> DependencySource {
    DependencySource::GitHubRelease {
        repository: repository.to_owned(),
        tag: tag.to_owned(),
    }
}

fn source_tags(repository: &str, tag: &str) -> DependencySource {
    DependencySource::GitHubTags {
        repository: repository.to_owned(),
        tag: tag.to_owned(),
    }
}

#[test]
fn discovers_declarations_with_metadata_and_observed_versions() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "connect/values.yaml",
        "connect:\n  version: \"1.8.5\"\n",
    );
    write(
        root,
        "immich/Chart.yaml",
        "apiVersion: v2\nname: immich\nappVersion: \"v3.4.3\"\n",
    );

    let mut connect = make_declaration(
        "connect/values.yaml",
        &["connect", "version"],
        source_tags("1password/connect-api", "{version}"),
        Some("connect-api"),
    );
    connect.requires_images = vec!["ghcr.io/1password/connect-api".to_owned()];
    connect.proof = Some(ProofConfig::HelmRender {
        chart: "charts/connect".to_owned(),
        release: Some("connect".to_owned()),
        values: vec!["values.yaml".to_owned()],
    });
    connect.max_bump = Some(DependencyBump::Patch);
    connect.min_age = Some("1h".to_owned());
    connect.ready_after = Some("5m".to_owned());

    let immich = make_declaration(
        "immich/Chart.yaml",
        &["appVersion"],
        source_release("immich-app/immich", "v{version}"),
        None,
    );
    let catalog = make_catalog(Managers::default(), vec![connect.clone(), immich]);
    let discovery = live_discovery::discover(root, &catalog).expect("discover declarations");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["connect-api", "immich-app-immich"]
    );

    let connect_dependency = &discovery.dependencies[0];
    assert_eq!(
        connect_dependency.source,
        DependencySourceSpec::Declaration {
            source: source_tags("1password/connect-api", "{version}")
        }
    );
    assert_eq!(connect_dependency.max_bump, Some(DependencyBump::Patch));
    assert_eq!(connect_dependency.min_age.as_deref(), Some("1h"));
    assert_eq!(connect_dependency.ready_after.as_deref(), Some("5m"));
    assert_eq!(
        connect_dependency.requires_images,
        ["ghcr.io/1password/connect-api"]
    );
    assert_eq!(
        connect_dependency.proofs,
        [connect.proof.take().expect("proof")]
    );
    assert_eq!(connect_dependency.declarations.len(), 1);
    assert_eq!(connect_dependency.declarations[0].index, 0);
    assert_eq!(
        connect_dependency.declarations[0].file,
        "connect/values.yaml"
    );
    assert_eq!(
        connect_dependency.declarations[0].path,
        ["connect", "version"]
    );
    assert_eq!(connect_dependency.occurrences.len(), 1);
    let occurrence = &connect_dependency.occurrences[0];
    assert_eq!(occurrence.adapter, "helm.values.version");
    assert_eq!(occurrence.adapter_version, 1);
    assert_eq!(occurrence.representation, Representation::Version);
    assert_eq!(occurrence.pin, None);
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["connect".to_owned(), "version".to_owned()]
        }
    );
    assert_eq!(occurrence.observed.raw, "1.8.5");
    assert_eq!(occurrence.observed.version.as_deref(), Some("1.8.5"));
    assert_eq!(occurrence.observed.tag, None);

    let immich_dependency = &discovery.dependencies[1];
    assert_eq!(immich_dependency.occurrences.len(), 1);
    let occurrence = &immich_dependency.occurrences[0];
    assert_eq!(occurrence.adapter, "helm.chart.app-version");
    assert_eq!(occurrence.observed.raw, "v3.4.3");
    assert_eq!(occurrence.observed.version.as_deref(), Some("3.4.3"));
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["appVersion".to_owned()]
        }
    );
}

#[test]
fn aggregates_declarations_with_the_same_source_and_explicit_name() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(root, "a/values.yaml", "tool:\n  version: 1.0.0\n");
    write(root, "b/values.yaml", "tool:\n  version: 2.0.0\n");
    let first = make_declaration(
        "a/values.yaml",
        &["tool", "version"],
        source_release("owner/demo", "v{version}"),
        None,
    );
    let second = make_declaration(
        "b/values.yaml",
        &["tool", "version"],
        source_release("owner/demo", "v{version}"),
        Some("demo-tool"),
    );
    let catalog = make_catalog(Managers::default(), vec![first, second]);
    let discovery = live_discovery::discover(root, &catalog).expect("aggregate declarations");
    assert_eq!(discovery.dependencies.len(), 1);
    let dependency = &discovery.dependencies[0];
    assert_eq!(dependency.name, "demo-tool");
    assert_eq!(dependency.declarations.len(), 2);
    assert_eq!(dependency.occurrences.len(), 2);
    assert_eq!(dependency.occurrences[0].file, "a/values.yaml");
    assert_eq!(dependency.occurrences[1].file, "b/values.yaml");
}

#[test]
#[allow(clippy::too_many_lines)]
fn discovers_helm_values_images_and_aggregates_by_canonical_repository() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "vector/values-kind.yaml",
        "\
vector:
  e2e:
    telemetrygenImage: ghcr.io/open-telemetry/opentelemetry-collector-contrib/telemetrygen:v0.167.0
    curlImage: curlimages/curl:8.24.0
",
    );
    write(
        root,
        "hack/e2e/values-common.yaml",
        "\
global:
  e2e:
    probeImage: mirror.gcr.io/library/busybox:1.37.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4
    timeoutSeconds: 180
",
    );
    write(
        root,
        "zigbee2mqtt/values-kind.yaml",
        "e2e:\n  probeImage: eclipse-mosquitto:2.0.23\n",
    );
    write(
        root,
        "app/values-kind.yaml",
        "otherImage: ghcr.io/org/app:v1.5.0\n",
    );
    write(
        root,
        "app/values.yaml",
        "\
image:
  repository: ghcr.io/org/app
  tag: \"1.2.3\"
  digest: \"\"
probeImage: \"\"
imagePullPolicy: IfNotPresent
otherImage: ghcr.io/org/app:v2.0.0
templatedImage: ghcr.io/${{ github.repository_owner }}/app:1.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover values images");
    let names: Vec<_> = discovery
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "docker-io-curlimages-curl",
            "docker-io-library-eclipse-mosquitto",
            "ghcr-io-open-telemetry-opentelemetry-collector-contrib-telemetrygen",
            "ghcr-io-org-app",
            "mirror-gcr-io-library-busybox",
        ]
    );

    let app = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-app")
        .expect("aggregated app dependency");
    assert_eq!(
        app.source,
        DependencySourceSpec::OciImage {
            repository: "ghcr.io/org/app".to_owned()
        }
    );
    assert_eq!(app.occurrences.len(), 2);
    assert_eq!(app.occurrences[0].file, "app/values-kind.yaml");
    assert_eq!(app.occurrences[1].file, "app/values.yaml");
    assert_eq!(
        app.occurrences[0].locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["otherImage".to_owned()]
        }
    );
    assert_eq!(
        app.occurrences[1].locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["otherImage".to_owned()]
        }
    );
    assert_eq!(app.occurrences[0].adapter, "helm.values.image-scalar");
    assert_eq!(app.occurrences[0].pin, Some(PinPolicy::Tag));
    assert_eq!(app.occurrences[0].observed.raw, "ghcr.io/org/app:v1.5.0");
    assert_eq!(app.occurrences[0].observed.tag.as_deref(), Some("v1.5.0"));
    assert_eq!(
        app.occurrences[0].observed.version.as_deref(),
        Some("1.5.0")
    );
    assert_eq!(app.occurrences[0].representation, Representation::Image);

    let curl = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "docker-io-curlimages-curl")
        .expect("curl dependency");
    assert_eq!(
        curl.source,
        DependencySourceSpec::OciImage {
            repository: "docker.io/curlimages/curl".to_owned()
        }
    );
    assert_eq!(
        curl.occurrences[0].locator,
        OccurrenceLocator::YamlScalar {
            path: vec![
                "vector".to_owned(),
                "e2e".to_owned(),
                "curlImage".to_owned()
            ]
        }
    );

    let busybox = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "mirror-gcr-io-library-busybox")
        .expect("busybox dependency");
    assert_eq!(busybox.occurrences[0].pin, Some(PinPolicy::TagAndDigest));
    assert_eq!(
        busybox.occurrences[0].observed.digest.as_deref(),
        Some("sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4")
    );

    assert_eq!(
        live_discovery::discover(root, &catalog).expect("second run"),
        discovery
    );
}

#[test]
fn helm_values_skips_flow_anchors_aliases_and_sequences() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "flow/values.yaml",
        "\
flow: { image: ghcr.io/org/flow:v1.0.0 }
anchored: &img ghcr.io/org/anchored:v1.0.0
alias: *img
sequence:
  - image: ghcr.io/org/sequence:v1.0.0
realImage: ghcr.io/org/real:v1.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover values");
    assert_eq!(discovery.dependencies.len(), 1);
    assert_eq!(discovery.dependencies[0].name, "ghcr-io-org-real");
    assert_eq!(discovery.dependencies[0].occurrences.len(), 1);
}

#[test]
fn discovers_artifacthub_images_with_crlf_comments_and_mapping_shape() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let chart = "\
apiVersion: v2\r
name: immich\r
annotations:\r
  artifacthub.io/images: |\r
    - name: immich-server\r
      image: ghcr.io/immich-app/immich-server:v3.1.0\r
    - name: immich-machine-learning\r
      # keep this comment\r
      image: ghcr.io/immich-app/immich-machine-learning:v3.1.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4\r
    - name: digest-only\r
      image: ghcr.io/immich-app/other@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r
    - name: unpinned\r
      image: ghcr.io/immich-app/unpinned\r
";
    write(root, "immich/Chart.yaml", chart);
    write(
        root,
        "mapped/Chart.yaml",
        "\
apiVersion: v2
name: mapped
annotations:
  artifacthub.io/images: |-
    app:
      image: ghcr.io/org/app:v1.0.0
    direct: ghcr.io/org/direct:v2.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover artifacthub");
    let names: Vec<_> = discovery
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "ghcr-io-immich-app-immich-machine-learning",
            "ghcr-io-immich-app-immich-server",
            "ghcr-io-immich-app-other",
            "ghcr-io-org-app",
            "ghcr-io-org-direct",
        ]
    );

    let machine = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-immich-app-immich-machine-learning")
        .expect("machine learning dependency");
    let occurrence = &machine.occurrences[0];
    assert_eq!(occurrence.adapter, "helm.chart.artifacthub-image");
    assert_eq!(occurrence.adapter_version, 1);
    assert_eq!(occurrence.representation, Representation::Image);
    assert_eq!(occurrence.pin, Some(PinPolicy::TagAndDigest));
    assert_eq!(
        occurrence.artifact.as_deref(),
        Some("immich-machine-learning")
    );
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::ArtifactHubImage {
            path: vec!["annotations".to_owned(), "artifacthub.io/images".to_owned()],
            entry: "immich-machine-learning".to_owned(),
        }
    );
    assert_eq!(
        occurrence.observed.raw,
        "ghcr.io/immich-app/immich-machine-learning:v3.1.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4"
    );
    assert_eq!(occurrence.observed.version.as_deref(), Some("3.1.0"));

    let digest_only = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-immich-app-other")
        .expect("digest only dependency");
    assert_eq!(digest_only.occurrences[0].pin, Some(PinPolicy::Digest));
    assert_eq!(digest_only.occurrences[0].observed.tag, None);
    assert_eq!(
        digest_only.occurrences[0].observed.digest.as_deref(),
        Some("sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );

    let mapped = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-app")
        .expect("mapping shape dependency");
    assert_eq!(mapped.occurrences[0].artifact.as_deref(), Some("app"));
    assert_eq!(
        mapped.occurrences[0].locator,
        OccurrenceLocator::ArtifactHubImage {
            path: vec!["annotations".to_owned(), "artifacthub.io/images".to_owned()],
            entry: "app".to_owned(),
        }
    );
}

#[test]
fn rejects_malformed_artifacthub_annotation_with_file_context() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "bad/Chart.yaml",
        "apiVersion: v2\nannotations:\n  artifacthub.io/images: \"not a block\"\n",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let error = live_discovery::discover(root, &catalog).expect_err("plain annotation rejected");
    assert!(matches!(error, DiscoveryError::Diagnostic { .. }));
    let text = error.to_string();
    assert!(text.contains("bad/Chart.yaml"), "{text}");
    assert!(text.contains("artifacthub.io/images"), "{text}");

    write(
        root,
        "bad/Chart.yaml",
        "apiVersion: v2\nannotations:\n  artifacthub.io/images: |\n    - name: [bad\n",
    );
    let error = live_discovery::discover(root, &catalog).expect_err("invalid inner YAML rejected");
    let text = error.to_string();
    assert!(text.contains("bad/Chart.yaml"), "{text}");
    assert!(text.contains("Artifact Hub"), "{text}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn discovers_workflow_inline_and_split_image_env_variants() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let renovate_digest = digest('b');
    let busybox_digest = digest('c');
    let other_digest = digest('d');
    let exact_digest = digest('e');
    let workflow = format!(
        "\
name: Validate Automation
on:
  pull_request:
env:
  MISE_AUTO_INSTALL: \"false\"
  CURL_IMAGE: curlimages/curl:8.24.0
jobs:
  renovate:
    runs-on: ubuntu-26.04
    env:
      REGISTRY: registry.rwx.im
      RENOVATE_IMAGE: ghcr.io/renovatebot/renovate:45.34.1
      RENOVATE_DIGEST: {renovate_digest}
    steps:
      - id: pull
        env:
          IMAGE: ghcr.io/${{{{ github.repository_owner }}}}/ser2net
          LOCAL_IMAGE: mirror.gcr.io/library/busybox:1.37.0@{busybox_digest}
          LOCAL_DIGEST: {busybox_digest}
      - id: push
        env:
          REPOSITORY: ghcr.io/org/other
          TAG: v2.0.0
          DIGEST: {other_digest}
      - name: Publish unique
        env:
          TOOL_IMAGE: ghcr.io/org/tool:1.0.0
  exact:
    env:
      IMAGE: ghcr.io/org/exact
      DIGEST: {exact_digest}
"
    );
    write(
        root,
        ".github/workflows/validate-automation.yaml",
        &workflow,
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover workflow");
    let names: Vec<_> = discovery
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "docker-io-curlimages-curl",
            "ghcr-io-org-exact",
            "ghcr-io-org-other",
            "ghcr-io-org-tool",
            "ghcr-io-renovatebot-renovate",
            "mirror-gcr-io-library-busybox",
        ]
    );

    let curl = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "docker-io-curlimages-curl")
        .expect("curl");
    let occurrence = &curl.occurrences[0];
    assert_eq!(occurrence.adapter, "github-actions.workflow.image-env");
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: "CURL_IMAGE".to_owned(),
            },
        }
    );
    assert_eq!(occurrence.pin, Some(PinPolicy::Tag));
    assert_eq!(occurrence.observed.raw, "curlimages/curl:8.24.0");
    assert_eq!(occurrence.observed.tag.as_deref(), Some("8.24.0"));
    assert_eq!(occurrence.observed.version.as_deref(), Some("8.24.0"));
    assert_eq!(occurrence.observed.digest, None);

    let renovate = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-renovatebot-renovate")
        .expect("renovate");
    assert_eq!(renovate.occurrences.len(), 1);
    let occurrence = &renovate.occurrences[0];
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Job {
                job: "renovate".to_owned(),
            },
            layout: WorkflowEnvLayout::SplitImageDigest {
                image_env: "RENOVATE_IMAGE".to_owned(),
                digest_env: "RENOVATE_DIGEST".to_owned(),
            },
        }
    );
    assert_eq!(occurrence.pin, Some(PinPolicy::TagAndDigest));
    assert_eq!(
        occurrence.observed.raw,
        "ghcr.io/renovatebot/renovate:45.34.1"
    );
    assert_eq!(occurrence.observed.tag.as_deref(), Some("45.34.1"));
    assert_eq!(occurrence.observed.version.as_deref(), Some("45.34.1"));
    assert_eq!(
        occurrence.observed.digest.as_deref(),
        Some(renovate_digest.as_str())
    );

    let other = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-other")
        .expect("other");
    assert_eq!(
        other.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Step {
                job: "renovate".to_owned(),
                step: "push".to_owned(),
            },
            layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
        }
    );
    assert_eq!(other.occurrences[0].pin, Some(PinPolicy::TagAndDigest));
    assert_eq!(
        other.occurrences[0].observed.raw,
        "ghcr.io/org/other:v2.0.0"
    );
    assert_eq!(
        other.occurrences[0].observed.version.as_deref(),
        Some("2.0.0")
    );

    let tool = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-tool")
        .expect("tool");
    assert_eq!(
        tool.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Step {
                job: "renovate".to_owned(),
                step: "Publish unique".to_owned(),
            },
            layout: WorkflowEnvLayout::Inline {
                env: "TOOL_IMAGE".to_owned(),
            },
        }
    );

    let exact = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-exact")
        .expect("exact");
    assert_eq!(
        exact.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Job {
                job: "exact".to_owned(),
            },
            layout: WorkflowEnvLayout::SplitImageDigest {
                image_env: "IMAGE".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
        }
    );
    assert_eq!(exact.occurrences[0].pin, Some(PinPolicy::Digest));
    assert_eq!(exact.occurrences[0].observed.raw, "ghcr.io/org/exact");
    assert_eq!(exact.occurrences[0].observed.tag, None);
    assert_eq!(
        exact.occurrences[0].observed.digest.as_deref(),
        Some(exact_digest.as_str())
    );

    let busybox = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "mirror-gcr-io-library-busybox")
        .expect("busybox");
    assert_eq!(busybox.occurrences.len(), 1);
    assert_eq!(busybox.occurrences[0].pin, Some(PinPolicy::TagAndDigest));
}

#[test]
fn workflow_skips_ambiguous_and_unnamed_step_scopes() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yml",
        "\
name: CI
jobs:
  build:
    steps:
      - name: Build
        env:
          IMAGE: ghcr.io/org/first:v1.0.0
      - name: Build
        env:
          IMAGE: ghcr.io/org/second:v2.0.0
      - env:
          IMAGE: ghcr.io/org/unnamed:v3.0.0
      - id: unique
        env:
          IMAGE: ghcr.io/org/unique:v4.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover workflow");
    assert_eq!(discovery.dependencies.len(), 1);
    assert_eq!(discovery.dependencies[0].name, "ghcr-io-org-unique");
    assert_eq!(
        discovery.dependencies[0].occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Step {
                job: "build".to_owned(),
                step: "unique".to_owned(),
            },
            layout: WorkflowEnvLayout::Inline {
                env: "IMAGE".to_owned(),
            },
        }
    );
}

#[test]
fn respects_manager_selection_and_excluded_paths() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "allowed/values-kind.yaml",
        "probeImage: ghcr.io/org/allowed:v1.0.0\n",
    );
    write(
        root,
        "ignored/values.yaml",
        "probeImage: ghcr.io/org/ignored:v1.0.0\n",
    );
    write(
        root,
        "allowed/Chart.yaml",
        "\
apiVersion: v2
annotations:
  artifacthub.io/images: |
    - name: chart
      image: ghcr.io/org/chart:v1.0.0
",
    );
    write(
        root,
        ".github/workflows/ci.yaml",
        "env:\n  IMAGE: ghcr.io/org/workflow:v1.0.0\n",
    );
    write(root, "decl/version.yaml", "version: 1.2.3\n");
    write(root, "ignored/version.yaml", "version: 9.9.9\n");
    let declaration = make_declaration(
        "decl/version.yaml",
        &["version"],
        source_release("owner/decl", "v{version}"),
        Some("decl"),
    );
    let ignored_declaration = make_declaration(
        "ignored/version.yaml",
        &["version"],
        source_release("owner/ignored", "v{version}"),
        Some("ignored"),
    );

    let helm_only = make_catalog(
        Managers {
            enable: vec!["helm".to_owned()],
            exclude_paths: vec!["ignored/**".to_owned()],
        },
        vec![declaration.clone(), ignored_declaration.clone()],
    );
    let discovery = live_discovery::discover(root, &helm_only).expect("helm only");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["decl", "ghcr-io-org-allowed", "ghcr-io-org-chart"]
    );

    let actions_only = make_catalog(
        Managers {
            enable: vec!["github-actions".to_owned()],
            exclude_paths: vec!["ignored/**".to_owned()],
        },
        vec![declaration, ignored_declaration],
    );
    let discovery = live_discovery::discover(root, &actions_only).expect("actions only");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["ghcr-io-org-workflow"]
    );

    let excluded_values = make_catalog(
        Managers {
            enable: Vec::new(),
            exclude_paths: vec!["allowed/values-kind.yaml".to_owned()],
        },
        Vec::new(),
    );
    let discovery = live_discovery::discover(root, &excluded_values).expect("excluded values");
    let names: Vec<_> = discovery
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect();
    assert!(names.contains(&"ghcr-io-org-chart"));
    assert!(names.contains(&"ghcr-io-org-workflow"));
    assert!(!names.contains(&"ghcr-io-org-allowed"));
}

#[test]
fn reports_declaration_path_and_shape_diagnostics() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let catalog = make_catalog(
        Managers::default(),
        vec![make_declaration(
            "missing/values.yaml",
            &["version"],
            source_release("owner/missing", "v{version}"),
            None,
        )],
    );
    let error = live_discovery::discover(root, &catalog).expect_err("missing declaration file");
    let text = error.to_string();
    assert!(text.contains("missing/values.yaml"), "{text}");
    assert!(text.contains("version"), "{text}");

    write(root, "app/values.yaml", "app:\n  other: 1.0.0\n");
    let catalog = make_catalog(
        Managers::default(),
        vec![make_declaration(
            "app/values.yaml",
            &["app", "version"],
            source_release("owner/app", "v{version}"),
            None,
        )],
    );
    let error = live_discovery::discover(root, &catalog).expect_err("missing scalar path");
    let text = error.to_string();
    assert!(text.contains("app/values.yaml"), "{text}");
    assert!(text.contains("app.version"), "{text}");

    write(
        root,
        "app/values.yaml",
        "app:\n  version:\n    nested: 1.0.0\n",
    );
    let error = live_discovery::discover(root, &catalog).expect_err("non-scalar path");
    let text = error.to_string();
    assert!(text.contains("app/values.yaml"), "{text}");
    assert!(text.contains("app.version"), "{text}");
    assert!(text.contains("literal scalar"), "{text}");

    write(root, "app/values.yaml", "app:\n  version: \"\"\n");
    let error = live_discovery::discover(root, &catalog).expect_err("empty scalar");
    let text = error.to_string();
    assert!(text.contains("app/values.yaml"), "{text}");
    assert!(text.contains("empty"), "{text}");
}

#[test]
fn rejects_conflicting_locators_and_dependency_id_collisions() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(root, "demo/values.yaml", "image: ghcr.io/org/app:v1.0.0\n");
    let conflict_catalog = make_catalog(
        Managers::default(),
        vec![make_declaration(
            "demo/values.yaml",
            &["image"],
            source_release("org/app", "v{version}"),
            Some("demo"),
        )],
    );
    let error = live_discovery::discover(root, &conflict_catalog).expect_err("conflicting locator");
    assert!(
        matches!(error, DiscoveryError::LocatorConflict { .. }),
        "{error}"
    );
    let text = error.to_string();
    assert!(text.contains("demo/values.yaml"), "{text}");
    assert!(text.contains("yaml-scalar"), "{text}");

    let collision_dir = tempfile::tempdir().expect("tempdir");
    let collision_root = collision_dir.path();
    write(
        collision_root,
        "a/values.yaml",
        "image: ghcr.io/org/app:v1.0.0\n",
    );
    write(
        collision_root,
        "b/values.yaml",
        "image: ghcr.io/org-app:v1.0.0\n",
    );
    let collision_catalog = make_catalog(Managers::default(), Vec::new());
    let error =
        live_discovery::discover(collision_root, &collision_catalog).expect_err("slug collision");
    assert!(
        matches!(
            error,
            DiscoveryError::DependencyIdCollision { ref name, .. } if name == "ghcr-io-org-app"
        ),
        "{error}"
    );
}

#[test]
fn serializes_discovery_as_json_and_round_trips() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(root, "app/values.yaml", "image: ghcr.io/org/app:v1.0.0\n");
    write(root, "decl/values.yaml", "app:\n  version: 1.2.3\n");
    write(
        root,
        ".github/workflows/ci.yaml",
        "env:\n  IMAGE: ghcr.io/org/workflow:v2.0.0\n",
    );
    let catalog = make_catalog(
        Managers::default(),
        vec![make_declaration(
            "decl/values.yaml",
            &["app", "version"],
            source_release("owner/app", "v{version}"),
            Some("declared-app"),
        )],
    );
    let discovery = live_discovery::discover(root, &catalog).expect("discover");
    let json = serde_json::to_string_pretty(&discovery).expect("serialize discovery");
    assert!(json.contains("\"kind\": \"oci.image\""));
    assert!(json.contains("\"kind\": \"declaration\""));
    assert!(json.contains("\"adapter\": \"helm.values.image-scalar\""));
    assert!(!json.contains("\"codec\""));
    assert!(!json.contains("\"manager\""));
    let parsed: Discovery = serde_json::from_str(&json).expect("deserialize discovery");
    assert_eq!(parsed, discovery);
}

fn lock_for_dependency(dependency: &DiscoveredDependency) -> DependencyLock {
    let artifact_names: BTreeSet<String> = dependency
        .occurrences
        .iter()
        .filter_map(|occurrence| occurrence.artifact.clone())
        .collect();
    let artifacts = artifact_names
        .into_iter()
        .map(|name| DependencyArtifactLock {
            name,
            registry: "ghcr.io".to_owned(),
            repository: "test/app".to_owned(),
            tag: "1.0.0".to_owned(),
            digest: digest('f'),
            kind: None,
        })
        .collect();
    let occurrences = dependency
        .occurrences
        .iter()
        .map(|occurrence| DependencyOccurrenceLock {
            file: occurrence.file.clone(),
            adapter: occurrence.adapter.clone(),
            adapter_version: occurrence.adapter_version,
            locator: occurrence.locator.clone(),
            representation: occurrence.representation,
            pin: occurrence.pin,
            artifact: occurrence.artifact.clone(),
            observed: occurrence.observed.clone(),
            proof_basis: None,
        })
        .collect();
    let version = dependency
        .occurrences
        .iter()
        .find_map(|occurrence| occurrence.observed.version.clone())
        .unwrap_or_else(|| "1.0.0".to_owned());
    let tag = dependency
        .occurrences
        .iter()
        .find_map(|occurrence| occurrence.observed.tag.clone())
        .unwrap_or_else(|| format!("v{version}"));
    DependencyLock {
        format: DEPENDENCY_LOCK_FORMAT,
        tool_version: "test".to_owned(),
        name: dependency.name.clone(),
        recipe_hash: digest('a'),
        version,
        tag,
        hold: false,
        source_ref: None,
        artifacts,
        occurrences,
        proofs: Vec::new(),
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn discovery_occurrences_validate_as_dependency_locks() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "decl/Chart.yaml",
        "\
apiVersion: v2
name: demo
appVersion: \"v1.2.3\"
annotations:
  artifacthub.io/images: |
    - name: app
      image: ghcr.io/org/chart-app:v1.0.0
    - name: pinned
      image: ghcr.io/org/chart-pinned:v1.1.0@sha256:1111111111111111111111111111111111111111111111111111111111111111
    - name: digest-only
      image: ghcr.io/org/chart-digest@sha256:2222222222222222222222222222222222222222222222222222222222222222
",
    );
    write(root, "decl/values.yaml", "service:\n  version: 2.3.4\n");
    write(
        root,
        "app/values.yaml",
        "\
tagImage: ghcr.io/org/values-tag:v1.2.3
digestImage: ghcr.io/org/values-digest@sha256:3333333333333333333333333333333333333333333333333333333333333333
pinnedImage: ghcr.io/org/values-pinned:v1.2.3@sha256:4444444444444444444444444444444444444444444444444444444444444444
",
    );
    write(
        root,
        ".github/workflows/ci.yaml",
        "\
env:
  CURL_IMAGE: curlimages/curl:8.24.0
  BUILD_IMAGE: ghcr.io/org/build:1.4.0
  BUILD_DIGEST: sha256:5555555555555555555555555555555555555555555555555555555555555555
jobs:
  release:
    env:
      RELEASE_IMAGE: ghcr.io/org/release
      RELEASE_DIGEST: sha256:6666666666666666666666666666666666666666666666666666666666666666
    steps:
      - id: publish
        env:
          REPOSITORY: ghcr.io/org/publish
          TAG: v2.0.0
          DIGEST: sha256:7777777777777777777777777777777777777777777777777777777777777777
",
    );
    let catalog = make_catalog(
        Managers::default(),
        vec![
            make_declaration(
                "decl/Chart.yaml",
                &["appVersion"],
                source_release("owner/chart", "v{version}"),
                None,
            ),
            make_declaration(
                "decl/values.yaml",
                &["service", "version"],
                source_release("owner/values", "v{version}"),
                None,
            ),
        ],
    );
    let discovery = live_discovery::discover(root, &catalog).expect("discover validation fixture");
    assert_ne!(discovery.dependencies.len(), 0);
    let mut version_lock = None;
    let mut image_lock = None;
    for dependency in &discovery.dependencies {
        let lock = lock_for_dependency(dependency);
        lock.validate(&dependency.name)
            .unwrap_or_else(|error| panic!("{}: {dependency:?}: {error}", dependency.name));
        if version_lock.is_none()
            && dependency
                .occurrences
                .iter()
                .any(|occurrence| occurrence.representation == Representation::Version)
        {
            version_lock = Some(lock.clone());
        }
        if image_lock.is_none()
            && dependency
                .occurrences
                .iter()
                .any(|occurrence| occurrence.pin == Some(PinPolicy::TagAndDigest))
        {
            image_lock = Some(lock);
        }
    }

    let mut invalid_version = version_lock.expect("version lock");
    let version_occurrence = invalid_version
        .occurrences
        .iter_mut()
        .find(|occurrence| occurrence.representation == Representation::Version)
        .expect("version occurrence");
    version_occurrence.observed.version = None;
    assert!(invalid_version.validate(&invalid_version.name).is_err());

    let mut invalid_image = image_lock.expect("image lock");
    let image_occurrence = invalid_image
        .occurrences
        .iter_mut()
        .find(|occurrence| occurrence.pin == Some(PinPolicy::TagAndDigest))
        .expect("tag-and-digest occurrence");
    image_occurrence.observed.digest = None;
    assert!(invalid_image.validate(&invalid_image.name).is_err());
}

#[test]
fn rejects_conflicting_aggregated_declaration_policies() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(root, "a/values.yaml", "app:\n  version: 1.0.0\n");
    write(root, "b/values.yaml", "app:\n  version: 2.0.0\n");
    let base = |file: &str| {
        let mut declaration = make_declaration(
            file,
            &["app", "version"],
            source_release("owner/demo", "v{version}"),
            None,
        );
        declaration.max_bump = Some(DependencyBump::Patch);
        declaration.min_age = Some("1h".to_owned());
        declaration.ready_after = Some("5m".to_owned());
        declaration
    };
    let first = base("a/values.yaml");
    let second = base("b/values.yaml");
    let catalog = make_catalog(Managers::default(), vec![first.clone(), second.clone()]);
    let discovery =
        live_discovery::discover(root, &catalog).expect("matching declaration policies aggregate");
    assert_eq!(discovery.dependencies.len(), 1);
    assert_eq!(
        discovery.dependencies[0].max_bump,
        Some(DependencyBump::Patch)
    );
    assert_eq!(discovery.dependencies[0].min_age.as_deref(), Some("1h"));
    assert_eq!(discovery.dependencies[0].ready_after.as_deref(), Some("5m"));

    for field in ["max_bump", "min_age", "ready_after"] {
        let mut conflicting = second.clone();
        match field {
            "max_bump" => conflicting.max_bump = Some(DependencyBump::Minor),
            "min_age" => conflicting.min_age = Some("2h".to_owned()),
            "ready_after" => conflicting.ready_after = Some("10m".to_owned()),
            _ => unreachable!(),
        }
        let catalog = make_catalog(Managers::default(), vec![first.clone(), conflicting]);
        let error =
            live_discovery::discover(root, &catalog).expect_err("conflicting policy rejected");
        assert!(
            matches!(error, DiscoveryError::Diagnostic { .. }),
            "{error}"
        );
        let text = error.to_string();
        assert!(text.contains(field), "{field}: {text}");
        assert!(text.contains("conflicting"), "{field}: {text}");
    }
}

#[test]
fn rejects_invalid_declaration_semver_and_line_separators() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let catalog = make_catalog(
        Managers::default(),
        vec![make_declaration(
            "app/values.yaml",
            &["app", "version"],
            source_release("owner/app", "v{version}"),
            None,
        )],
    );
    for (yaml_value, expected) in [
        ("\"latest\"", "SemVer"),
        ("\"1.2\"", "SemVer"),
        ("\"V1.2.3\"", "SemVer"),
        ("\"1.2.3\\u2028extra\"", "single-line"),
        ("\"1.2.3\\u2029extra\"", "single-line"),
        ("\"1.2.3\\u0007extra\"", "single-line"),
        ("\" 1.2.3 \"", "single-line"),
    ] {
        write(
            root,
            "app/values.yaml",
            &format!("app:\n  version: {yaml_value}\n"),
        );
        let error = live_discovery::discover(root, &catalog)
            .expect_err("invalid declaration scalar rejected");
        assert!(
            matches!(error, DiscoveryError::Diagnostic { .. }),
            "{error}"
        );
        let text = error.to_string();
        assert!(text.contains("app/values.yaml"), "{yaml_value}: {text}");
        assert!(text.contains(expected), "{yaml_value}: {text}");
    }
}

#[test]
fn rejects_declaration_paths_that_are_skipped_missing_or_not_regular() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(root, "revendor/values.yaml", "app:\n  version: 1.0.0\n");
    write(root, "locks/values.yaml", "app:\n  version: 1.0.0\n");
    write(root, "excluded/values.yaml", "app:\n  version: 1.0.0\n");
    write(root, "app/values.yaml", "app:\n  version: 1.0.0\n");
    fs::create_dir_all(root.join("directory.yaml")).expect("directory fixture");

    let mut catalog = make_catalog(
        Managers {
            enable: Vec::new(),
            exclude_paths: vec!["excluded/**".to_owned()],
        },
        vec![make_declaration(
            "excluded/values.yaml",
            &["app", "version"],
            source_release("owner/excluded", "v{version}"),
            None,
        )],
    );
    catalog.settings.lock_dir = "locks".to_owned();
    catalog.settings.dependency_lock_dir = "dependency-locks".to_owned();
    let discovery = live_discovery::discover(root, &catalog).expect("excluded declaration skipped");
    assert_eq!(discovery.dependencies.len(), 0);

    for (file, expected) in [
        ("revendor/values.yaml", "skipped directory"),
        ("locks/values.yaml", "skipped directory"),
        ("missing/values.yaml", "missing"),
        ("directory.yaml", "not a regular file"),
    ] {
        let mut catalog = make_catalog(
            Managers::default(),
            vec![make_declaration(
                file,
                &["app", "version"],
                source_release("owner/check", "v{version}"),
                None,
            )],
        );
        catalog.settings.lock_dir = "locks".to_owned();
        catalog.settings.dependency_lock_dir = "dependency-locks".to_owned();
        let error =
            live_discovery::discover(root, &catalog).expect_err("unwalked declaration rejected");
        let text = error.to_string();
        assert!(text.contains(file), "{file}: {text}");
        assert!(text.contains(expected), "{file}: {text}");
    }
}

#[cfg(unix)]
#[test]
fn rejects_symlink_declarations_without_reading_outside_root() {
    use std::os::unix::fs as unix_fs;

    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let outside = tempfile::tempdir().expect("outside");
    write(outside.path(), "values.yaml", "app:\n  version: 9.9.9\n");
    unix_fs::symlink(outside.path().join("values.yaml"), root.join("linked.yaml"))
        .expect("file symlink");
    unix_fs::symlink(outside.path(), root.join("linked-dir")).expect("directory symlink");

    for file in ["linked.yaml", "linked-dir/values.yaml"] {
        let catalog = make_catalog(
            Managers::default(),
            vec![make_declaration(
                file,
                &["app", "version"],
                source_release("owner/outside", "v{version}"),
                None,
            )],
        );
        let error =
            live_discovery::discover(root, &catalog).expect_err("symlink declaration rejected");
        let text = error.to_string();
        assert!(text.contains(file), "{file}: {text}");
        assert!(text.contains("symlink"), "{file}: {text}");
        assert!(!text.contains("9.9.9"), "{file}: {text}");
    }
}

#[cfg(unix)]
#[test]
fn walk_skips_symlinks_and_non_utf8_files() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs as unix_fs;

    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let outside = tempfile::tempdir().expect("outside");
    write(
        outside.path(),
        "values.yaml",
        "probeImage: ghcr.io/org/outside:v1.0.0\n",
    );
    unix_fs::symlink(
        outside.path().join("values.yaml"),
        root.join("values-symlink.yaml"),
    )
    .expect("symlink");
    let mut non_utf8 = root.to_path_buf();
    non_utf8.push(OsString::from_vec(b"values-\xff.yaml".to_vec()));
    fs::write(&non_utf8, "probeImage: ghcr.io/org/nonutf8:v1.0.0\n").expect("write non-utf8");
    write(
        root,
        "good/values.yaml",
        "probeImage: ghcr.io/org/good:v1.0.0\n",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery =
        live_discovery::discover(root, &catalog).expect("discover skips non-utf8 and symlinks");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["ghcr-io-org-good"]
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn workflow_discovers_workflow_job_and_step_occurrences_independently() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yaml",
        "\
name: Overrides
env:
  IMAGE: ghcr.io/org/workflow:v1.0.0
  KEEP_IMAGE: ghcr.io/org/keep:v1.1.0
  STEP_ONLY_IMAGE: ghcr.io/org/workflow-step-only:v1.2.0
  SPLIT_IMAGE: ghcr.io/org/split:v1.3.0
  SPLIT_DIGEST: sha256:8888888888888888888888888888888888888888888888888888888888888888
jobs:
  job-shadow:
    env:
      IMAGE: ghcr.io/org/job:v2.0.0
      SPLIT_DIGEST: sha256:9999999999999999999999999999999999999999999999999999999999999999
  step-shadow:
    steps:
      - id: one
        env:
          IMAGE: ghcr.io/org/step:v3.0.0
          STEP_ONLY_IMAGE: ghcr.io/org/step-shadow-only:v3.1.0
  job-shadowed-by-step:
    env:
      IMAGE: ghcr.io/org/job-shadowed:v4.0.0
    steps:
      - id: override
        env:
          IMAGE: ghcr.io/org/step-override:v5.0.0
  split-job-shadow:
    env:
      SPLIT_JOB_IMAGE: ghcr.io/org/split-job:v6.0.0
      SPLIT_JOB_DIGEST: sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    steps:
      - id: drop
        env:
          SPLIT_JOB_DIGEST: sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover overridden workflow");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        [
            "ghcr-io-org-job",
            "ghcr-io-org-job-shadowed",
            "ghcr-io-org-keep",
            "ghcr-io-org-split",
            "ghcr-io-org-split-job",
            "ghcr-io-org-step",
            "ghcr-io-org-step-override",
            "ghcr-io-org-step-shadow-only",
            "ghcr-io-org-workflow",
            "ghcr-io-org-workflow-step-only",
        ]
    );
    let keep = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-keep")
        .expect("workflow env");
    assert_eq!(
        keep.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: "KEEP_IMAGE".to_owned(),
            },
        }
    );
    let workflow = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-workflow")
        .expect("shadowed workflow env");
    assert_eq!(workflow.occurrences.len(), 1);
    assert_eq!(
        workflow.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: "IMAGE".to_owned(),
            },
        }
    );
    let workflow_step_only = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-workflow-step-only")
        .expect("workflow env shadowed by a step");
    assert_eq!(workflow_step_only.occurrences.len(), 1);
    assert_eq!(
        workflow_step_only.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: "STEP_ONLY_IMAGE".to_owned(),
            },
        }
    );
    let step_only = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-step-shadow-only")
        .expect("step env override");
    assert_eq!(step_only.occurrences.len(), 1);
    assert_eq!(
        step_only.occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Step {
                job: "step-shadow".to_owned(),
                step: "one".to_owned(),
            },
            layout: WorkflowEnvLayout::Inline {
                env: "STEP_ONLY_IMAGE".to_owned(),
            },
        }
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn workflow_scope_overrides_are_discovered_and_editable_without_rewriting_narrower_scope() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let source = "\
name: Overrides
env:
  IMAGE: ghcr.io/org/app:1.0.0
jobs:
  override:
    env:
      IMAGE: ghcr.io/org/app:2.0.0
    steps:
      - run: echo override
  inherit:
    steps:
      - run: echo $IMAGE
  job:
    env:
      JOB_IMAGE: ghcr.io/org/job:1.0.0
    steps:
      - id: override
        env:
          JOB_IMAGE: ghcr.io/org/job:2.0.0
        run: echo override
      - id: inherit
        run: echo $JOB_IMAGE
";
    write(root, ".github/workflows/ci.yaml", source);
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover workflow overrides");

    let app = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-app")
        .expect("workflow image dependency");
    let app_scopes: Vec<WorkflowScope> = app
        .occurrences
        .iter()
        .filter_map(|occurrence| match &occurrence.locator {
            OccurrenceLocator::WorkflowEnv { scope, .. } => Some(scope.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(app_scopes.len(), 2);
    assert!(app_scopes.contains(&WorkflowScope::Workflow {}));
    assert!(app_scopes.contains(&WorkflowScope::Job {
        job: "override".to_owned(),
    }));

    let job = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-job")
        .expect("job image dependency");
    let job_scopes: Vec<WorkflowScope> = job
        .occurrences
        .iter()
        .filter_map(|occurrence| match &occurrence.locator {
            OccurrenceLocator::WorkflowEnv { scope, .. } => Some(scope.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(job_scopes.len(), 2);
    assert!(job_scopes.contains(&WorkflowScope::Job {
        job: "job".to_owned(),
    }));
    assert!(job_scopes.contains(&WorkflowScope::Step {
        job: "job".to_owned(),
        step: "override".to_owned(),
    }));

    let tag = |value| ImageTag::parse(value).expect("tag");
    let workflow_edit = adapters::workflow_image_env(
        source,
        &WorkflowImageEnvRequest {
            file: ".github/workflows/ci.yaml".to_owned(),
            scope: WorkflowEnvScope::Workflow,
            layout: EditWorkflowEnvLayout::Single {
                image_env: "IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("1.1.0")),
        },
    )
    .expect("edit workflow scope");
    let edited = workflow_edit.apply().expect("apply workflow edit");
    assert_eq!(
        edited,
        source.replace("ghcr.io/org/app:1.0.0", "ghcr.io/org/app:1.1.0")
    );
    assert!(edited.contains("IMAGE: ghcr.io/org/app:2.0.0"));

    let job_edit = adapters::workflow_image_env(
        source,
        &WorkflowImageEnvRequest {
            file: ".github/workflows/ci.yaml".to_owned(),
            scope: WorkflowEnvScope::Job {
                job: "job".to_owned(),
            },
            layout: EditWorkflowEnvLayout::Single {
                image_env: "JOB_IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("1.1.0")),
        },
    )
    .expect("edit job scope");
    let edited = job_edit.apply().expect("apply job edit");
    assert_eq!(
        edited,
        source.replace("ghcr.io/org/job:1.0.0", "ghcr.io/org/job:1.1.0")
    );
    assert!(edited.contains("JOB_IMAGE: ghcr.io/org/job:2.0.0"));
}

#[test]
fn workflow_skips_invalid_env_names_and_unrelated_inline_refs() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yaml",
        "\
name: Names
env:
  CURL-IMAGE: ghcr.io/org/invalid-hyphen:v1.0.0
  1IMAGE: ghcr.io/org/invalid-digit:v1.0.0
  \"BAD IMAGE\": ghcr.io/org/invalid-space:v1.0.0
  PROXY_HOST: ghcr.io/org/proxy:v1.0.0
  CRON: ghcr.io/org/cron:v1.0.0
  VALID_IMAGE: ghcr.io/org/valid:v1.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery =
        live_discovery::discover(root, &catalog).expect("discover valid env names only");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["ghcr-io-org-valid"]
    );
    assert_eq!(
        discovery.dependencies[0].occurrences[0].locator,
        OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: "VALID_IMAGE".to_owned(),
            },
        }
    );
}

#[test]
fn artifacthub_scans_metadata_annotations_and_rejects_invalid_entries() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "meta/Chart.yaml",
        "\
apiVersion: v2
name: meta
metadata:
  annotations:
    artifacthub.io/images: |
      - name: app
        image: ghcr.io/org/meta:v1.0.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery =
        live_discovery::discover(root, &catalog).expect("discover metadata annotations");
    assert_eq!(discovery.dependencies.len(), 1);
    let occurrence = &discovery.dependencies[0].occurrences[0];
    assert_eq!(
        occurrence.locator,
        OccurrenceLocator::ArtifactHubImage {
            path: vec![
                "metadata".to_owned(),
                "annotations".to_owned(),
                "artifacthub.io/images".to_owned(),
            ],
            entry: "app".to_owned(),
        }
    );

    let cases = [
        (
            "\
annotations:
  artifacthub.io/images: >-
    - name: app
      image: ghcr.io/org/folded:v1.0.0
",
            "folded",
        ),
        (
            "\
annotations:
  artifacthub.io/images: |
    - name: app
      image: ghcr.io/org/first:v1.0.0
    - name: app
      image: ghcr.io/org/second:v2.0.0
",
            "duplicate",
        ),
        (
            "\
annotations:
  artifacthub.io/images: |
    - name: \" app \"
      image: ghcr.io/org/spaced:v1.0.0
",
            "trimmed",
        ),
        (
            "\
annotations:
  artifacthub.io/images: |
    - name: \"app\\u0007\"
      image: ghcr.io/org/control:v1.0.0
",
            "control",
        ),
        (
            "\
annotations:
  artifacthub.io/images: |
    - name: \"\"
      image: ghcr.io/org/empty:v1.0.0
",
            "entry name",
        ),
    ];
    for (chart, expected) in cases {
        let case_dir = tempfile::tempdir().expect("case tempdir");
        write(case_dir.path(), "app/Chart.yaml", chart);
        let catalog = make_catalog(Managers::default(), Vec::new());
        let error = live_discovery::discover(case_dir.path(), &catalog)
            .expect_err("invalid annotation rejected");
        let text = error.to_string();
        assert!(text.contains("app/Chart.yaml"), "{expected}: {text}");
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn helm_values_recognizes_image_name_and_skips_image_proxy_and_structural_keys() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "app/values.yaml",
        "\
image:
  repository: ghcr.io/org/repository:v1.0.0
  registry: ghcr.io/org/registry:v1.0.0
  tag: \"1.0.0\"
  digest: sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
  name: ghcr.io/org/name:v1.0.0
  full: ghcr.io/org/full:v1.1.0
imageProxy: ghcr.io/org/proxy:v1.2.0
probeImage: ghcr.io/org/probe:v1.3.0
",
    );
    let catalog = make_catalog(Managers::default(), Vec::new());
    let discovery = live_discovery::discover(root, &catalog).expect("discover values");
    assert_eq!(
        discovery
            .dependencies
            .iter()
            .map(|dependency| dependency.name.as_str())
            .collect::<Vec<_>>(),
        ["ghcr-io-org-full", "ghcr-io-org-name", "ghcr-io-org-probe",]
    );
    let name = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-name")
        .expect("image.name dependency");
    assert_eq!(
        name.occurrences[0].locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["image".to_owned(), "name".to_owned()],
        }
    );
    let full = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "ghcr-io-org-full")
        .expect("image.full dependency");
    assert_eq!(
        full.occurrences[0].locator,
        OccurrenceLocator::YamlScalar {
            path: vec!["image".to_owned(), "full".to_owned()],
        }
    );
}
