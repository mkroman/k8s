//! Dependency lock validation and TOML round-trip tests.

use super::{
    DEPENDENCY_LOCK_FORMAT, DependencyArtifactLock, DependencyLock, DependencyLockError,
    DependencyOccurrenceLock, DependencyProofLock, OccurrenceLocator, OccurrenceValue, PinPolicy,
    Representation, WorkflowEnvLayout, WorkflowScope,
};

fn digest(byte: &str) -> String {
    format!("sha256:{}", byte.repeat(64))
}

fn artifact() -> DependencyArtifactLock {
    DependencyArtifactLock {
        name: "app".to_owned(),
        registry: "ghcr.io".to_owned(),
        repository: "owner/app".to_owned(),
        tag: "v1.2.3".to_owned(),
        digest: digest("b"),
        kind: Some("oci-image".to_owned()),
    }
}

fn occurrence_with(
    file: &str,
    locator: OccurrenceLocator,
    representation: Representation,
    pin: Option<PinPolicy>,
    observed: OccurrenceValue,
) -> DependencyOccurrenceLock {
    DependencyOccurrenceLock {
        file: file.to_owned(),
        adapter: "helm.chart.app-version".to_owned(),
        adapter_version: 1,
        locator,
        representation,
        pin,
        artifact: Some("app".to_owned()),
        observed,
        proof_basis: Some("helm.render".to_owned()),
    }
}

fn occurrence(
    file: &str,
    locator: OccurrenceLocator,
    observed: OccurrenceValue,
) -> DependencyOccurrenceLock {
    occurrence_with(file, locator, Representation::Version, None, observed)
}

fn observed(raw: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: raw.to_owned(),
        version: Some("1.2.3".to_owned()),
        tag: Some("v1.2.3".to_owned()),
        digest: None,
    }
}

fn image_tag_digest_observed(raw: &str, tag: &str, digest: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: raw.to_owned(),
        version: None,
        tag: Some(tag.to_owned()),
        digest: Some(digest.to_owned()),
    }
}

fn image_digest_observed(raw: &str, digest: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: raw.to_owned(),
        version: None,
        tag: None,
        digest: Some(digest.to_owned()),
    }
}

fn split_observed(digest: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: String::new(),
        version: None,
        tag: Some("v1.2.3".to_owned()),
        digest: Some(digest.to_owned()),
    }
}

fn digest_observed(digest: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: String::new(),
        version: None,
        tag: None,
        digest: Some(digest.to_owned()),
    }
}

fn commit_observed(raw: &str) -> OccurrenceValue {
    OccurrenceValue {
        raw: raw.to_owned(),
        version: None,
        tag: None,
        digest: None,
    }
}

fn lock() -> DependencyLock {
    DependencyLock {
        format: DEPENDENCY_LOCK_FORMAT,
        tool_version: "0.2.7".to_owned(),
        name: "demo".to_owned(),
        recipe_hash: digest("a"),
        version: "1.2.3".to_owned(),
        tag: "v1.2.3".to_owned(),
        hold: false,
        source_ref: Some("github.release:42".to_owned()),
        artifacts: vec![artifact()],
        occurrences: vec![occurrence(
            "apps/demo/values.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["image".to_owned(), "tag".to_owned()],
            },
            observed("1.2.3"),
        )],
        proofs: vec![DependencyProofLock {
            kind: "helm.render".to_owned(),
            basis: "chart".to_owned(),
            result: Some("ok".to_owned()),
        }],
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn round_trips_all_locator_and_policy_variants() {
    let mut dependency_lock = lock();
    dependency_lock.occurrences = vec![
        occurrence(
            "a.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["image".to_owned(), "tag".to_owned()],
            },
            observed("1.2.3"),
        ),
        occurrence_with(
            "b.yaml",
            OccurrenceLocator::ArtifactHubImage {
                path: vec!["annotations".to_owned(), "artifacthub.io/images".to_owned()],
                entry: "app".to_owned(),
            },
            Representation::Image,
            Some(PinPolicy::TagAndDigest),
            image_tag_digest_observed("ghcr.io/owner/app:v1.2.3", "v1.2.3", &digest("b")),
        ),
        occurrence_with(
            "c.yaml",
            OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Workflow {},
                layout: WorkflowEnvLayout::Inline {
                    env: "IMAGE".to_owned(),
                },
            },
            Representation::Image,
            Some(PinPolicy::Tag),
            observed("ghcr.io/owner/app:v1.2.3"),
        ),
        occurrence_with(
            "d.yaml",
            OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Job {
                    job: "build".to_owned(),
                },
                layout: WorkflowEnvLayout::SplitImageDigest {
                    image_env: "IMAGE".to_owned(),
                    digest_env: "DIGEST".to_owned(),
                },
            },
            Representation::Image,
            Some(PinPolicy::TagAndDigest),
            split_observed(&digest("c")),
        ),
        occurrence_with(
            "e.yaml",
            OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Step {
                    job: "build".to_owned(),
                    step: "push".to_owned(),
                },
                layout: WorkflowEnvLayout::Inline {
                    env: "IMAGE".to_owned(),
                },
            },
            Representation::Digest,
            Some(PinPolicy::Digest),
            digest_observed(&digest("d")),
        ),
        occurrence_with(
            "f.txt",
            OccurrenceLocator::ImageRefFile {},
            Representation::Image,
            Some(PinPolicy::Digest),
            image_digest_observed("ghcr.io/owner/app", &digest("c")),
        ),
        occurrence_with(
            "g.yaml",
            OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Job {
                    job: "build".to_owned(),
                },
                layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                    repository_env: "REPOSITORY".to_owned(),
                    tag_env: "TAG".to_owned(),
                    digest_env: "DIGEST".to_owned(),
                },
            },
            Representation::Image,
            Some(PinPolicy::TagAndDigest),
            split_observed(&digest("e")),
        ),
        occurrence_with(
            "h.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["image".to_owned(), "tag".to_owned()],
            },
            Representation::Tag,
            Some(PinPolicy::Tag),
            observed("v1.2.3"),
        ),
        occurrence_with(
            "i.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["image".to_owned(), "digest".to_owned()],
            },
            Representation::Digest,
            Some(PinPolicy::Digest),
            digest_observed(&digest("f")),
        ),
        occurrence_with(
            "j.yaml",
            OccurrenceLocator::YamlScalar {
                path: vec!["commit".to_owned()],
            },
            Representation::Commit,
            None,
            commit_observed("0123456789abcdef"),
        ),
    ];
    dependency_lock
        .validate("demo")
        .expect("all locator and policy variants validate");
    let text = dependency_lock.to_toml().expect("serialises");
    let parsed: DependencyLock = toml::from_str(&text).expect("parses");
    assert_eq!(parsed, dependency_lock);
    assert_eq!(parsed.to_toml().expect("serialises"), text);
}

#[test]
#[allow(clippy::too_many_lines)]
fn parses_canonical_schema_names() {
    let text = format!(
        r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[artifacts]]
name = "app"
registry = "ghcr.io"
repository = "owner/app"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "a.yaml"
adapter = "helm.chart.app-version"
adapter_version = 1
representation = "version"
artifact = "app"

[occurrences.locator]
kind = "yaml-scalar"
path = ["image", "tag"]

[occurrences.observed]
raw = "1.2.3"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "b.yaml"
adapter = "helm.chart.image"
adapter_version = 2
representation = "image"
pin = "tag-and-digest"

[occurrences.locator]
kind = "artifact-hub-image"
path = ["annotations", "artifacthub.io/images"]
entry = "app"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "c.yaml"
adapter = "workflow.image-env.inline"
adapter_version = 1
representation = "image"
pin = "tag"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "d.yaml"
adapter = "workflow.image-env.split"
adapter_version = 1
representation = "image"
pin = "digest"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "job"
job = "build"

[occurrences.locator.layout]
kind = "split-image-digest"
image_env = "IMAGE"
digest_env = "DIGEST"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "e.txt"
adapter = "workflow.image-ref"
adapter_version = 1
representation = "digest"
pin = "digest"

[occurrences.locator]
kind = "image-ref-file"

[occurrences.observed]
digest = "{}"

[[occurrences]]
file = "f.yaml"
adapter = "yaml.tag"
adapter_version = 1
representation = "tag"
pin = "tag"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "step"
job = "build"
step = "push"

[occurrences.locator.layout]
kind = "split-repository-tag-digest"
repository_env = "REPOSITORY"
tag_env = "TAG"
digest_env = "DIGEST"

[occurrences.observed]
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "g.yaml"
adapter = "git.commit"
adapter_version = 1
representation = "commit"

[occurrences.locator]
kind = "yaml-scalar"
path = ["commit"]

[occurrences.observed]
raw = "0123456789abcdef"
"#,
        digest("a"),
        digest("b"),
        digest("c"),
        digest("d"),
        digest("e"),
        digest("f"),
    );
    let dependency_lock: DependencyLock = toml::from_str(&text).expect("canonical lock parses");
    dependency_lock
        .validate("demo")
        .expect("canonical lock validates");
    let serialized = dependency_lock.to_toml().expect("serialises");
    assert!(serialized.contains("representation = \"version\""));
    assert!(serialized.contains("pin = \"tag-and-digest\""));
    assert!(serialized.contains("kind = \"workflow-env\""));
    assert!(serialized.contains("kind = \"split-repository-tag-digest\""));
    assert!(serialized.contains("raw = \"1.2.3\""));
}

#[test]
fn parses_minimal_lock_with_defaults() {
    let text = format!(
        r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"
"#,
        digest("a")
    );
    let dependency_lock: DependencyLock = toml::from_str(&text).expect("parses");
    assert!(!dependency_lock.hold);
    assert_eq!(dependency_lock.source_ref, None);
    assert_eq!(dependency_lock.artifacts, Vec::new());
    assert_eq!(dependency_lock.occurrences, Vec::new());
    assert_eq!(dependency_lock.proofs, Vec::new());
    dependency_lock
        .validate("demo")
        .expect("minimal lock validates");
}

#[test]
fn rejects_bad_format_and_names() {
    let mut dependency_lock = lock();
    dependency_lock.format = 2;
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::Format { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.name = "other".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::WrongDependency { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.name = "Bad_Name".to_owned();
    assert!(matches!(
        dependency_lock.validate("Bad_Name"),
        Err(DependencyLockError::InvalidName { .. })
    ));
}

#[test]
fn rejects_unresolved_artifact_references() {
    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].artifact = Some("missing".to_owned());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::UnknownArtifact { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].artifact = None;
    dependency_lock
        .validate("demo")
        .expect("occurrence without artifact validates");
}

#[test]
fn round_trips_hold_flag() {
    let mut dependency_lock = lock();
    dependency_lock.hold = true;
    let text = dependency_lock.to_toml().expect("serialises");
    let parsed: DependencyLock = toml::from_str(&text).expect("parses");
    assert!(parsed.hold);
    assert_eq!(parsed, dependency_lock);
}

#[test]
fn rejects_invalid_hashes_and_digests() {
    let mut dependency_lock = lock();
    dependency_lock.recipe_hash = "sha256:xyz".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidRecipeHash { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.recipe_hash = format!("sha256:{}", "A".repeat(64));
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidRecipeHash { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.artifacts[0].digest = "sha256:1234".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidDigest { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.artifacts[0].digest = format!("sha256:{}", "F".repeat(64));
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidDigest { .. })
    ));
}

#[test]
fn rejects_invalid_artifacts() {
    let mut dependency_lock = lock();
    dependency_lock.artifacts.push(artifact());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::DuplicateArtifact { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.artifacts[0].registry = String::new();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.artifacts[0].kind = Some(String::new());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));

    for (field, value) in [
        ("name", " app"),
        ("registry", "ghcr.io "),
        ("repository", "owner/\tapp"),
        ("tag", "v1.2.3\n"),
        ("kind", " oci-image"),
    ] {
        let mut dependency_lock = lock();
        match field {
            "name" => dependency_lock.artifacts[0].name = value.to_owned(),
            "registry" => dependency_lock.artifacts[0].registry = value.to_owned(),
            "repository" => dependency_lock.artifacts[0].repository = value.to_owned(),
            "tag" => dependency_lock.artifacts[0].tag = value.to_owned(),
            "kind" => dependency_lock.artifacts[0].kind = Some(value.to_owned()),
            _ => unreachable!(),
        }
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::EmptyField { .. })
            ),
            "artifact field {field} value {value:?} must be rejected"
        );
    }
}

#[test]
fn validates_adapter_grammar_and_version() {
    for adapter in [
        "helm.chart.app-version",
        "a.b",
        "workflow.image-env.inline",
        "github-release.tags",
        "github.release",
        "github-actions.workflow.image-env",
        "artifact.hub-image",
        "9helm.9chart",
    ] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].adapter = adapter.to_owned();
        dependency_lock
            .validate("demo")
            .unwrap_or_else(|error| panic!("adapter {adapter:?} must validate: {error}"));
    }

    for adapter in [
        "",
        "helm",
        "helm.",
        ".helm",
        "helm..chart",
        "Helm.chart",
        "Helm.x",
        "helm.Chart",
        "helm.chart-",
        "helm.ch--art",
        "helm-.chart",
        "-helm.chart",
        "helm.-chart",
        "helm.chart.name_more",
        "helm/chart",
        "helm chart",
        "helm.chart.",
        "helm.chart\n",
    ] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].adapter = adapter.to_owned();
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidAdapter { .. })
            ),
            "adapter {adapter:?} must be rejected"
        );
    }

    let mut dependency_lock = lock();
    let too_long = format!("helm.{}", "a".repeat(92));
    assert_eq!(too_long.len(), 97);
    dependency_lock.occurrences[0].adapter = too_long;
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidAdapter { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].adapter_version = 0;
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidAdapterVersion { .. })
    ));
}

#[test]
fn enforces_representation_pin_matrix() {
    let pins = [
        None,
        Some(PinPolicy::Tag),
        Some(PinPolicy::TagAndDigest),
        Some(PinPolicy::Digest),
    ];
    for representation in [
        Representation::Version,
        Representation::Image,
        Representation::Tag,
        Representation::Digest,
        Representation::Commit,
    ] {
        for pin in pins {
            let expected_valid = matches!(
                (representation, pin),
                (Representation::Version | Representation::Commit, None)
                    | (Representation::Image, Some(_))
                    | (Representation::Tag, Some(PinPolicy::Tag))
                    | (Representation::Digest, Some(PinPolicy::Digest))
            );
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].representation = representation;
            dependency_lock.occurrences[0].pin = pin;
            dependency_lock.occurrences[0].observed = match (representation, pin) {
                (Representation::Version, _) => OccurrenceValue {
                    raw: "1.2.3".to_owned(),
                    version: Some("1.2.3".to_owned()),
                    tag: None,
                    digest: None,
                },
                (Representation::Image, Some(PinPolicy::Tag)) => OccurrenceValue {
                    raw: "ghcr.io/owner/app:v1.2.3".to_owned(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
                (Representation::Image, Some(PinPolicy::TagAndDigest)) => {
                    image_tag_digest_observed("ghcr.io/owner/app:v1.2.3", "v1.2.3", &digest("b"))
                }
                (Representation::Image, Some(PinPolicy::Digest)) => {
                    image_digest_observed("ghcr.io/owner/app", &digest("b"))
                }
                (Representation::Tag, _) => OccurrenceValue {
                    raw: "v1.2.3".to_owned(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
                (Representation::Digest, _) => digest_observed(&digest("b")),
                (Representation::Commit, _) => commit_observed("0123456789abcdef"),
                (Representation::Image, None) => observed("ghcr.io/owner/app:v1.2.3"),
            };
            let result = dependency_lock.validate("demo");
            if expected_valid {
                result.unwrap_or_else(|error| {
                    panic!(
                        "representation {representation:?} with pin {pin:?} must validate: {error}"
                    )
                });
            } else {
                assert!(
                    matches!(
                        result,
                        Err(DependencyLockError::InvalidRepresentationPin { .. })
                    ),
                    "representation {representation:?} with pin {pin:?} must be rejected"
                );
            }
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn rejects_invalid_locators_and_workflow_layouts() {
    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].locator = OccurrenceLocator::YamlScalar {
        path: vec!["image".to_owned(), String::new()],
    };
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidLocator { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].locator = OccurrenceLocator::YamlScalar {
        path: vec!["image".to_owned(), "tag\u{0007}".to_owned()],
    };
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidLocator { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
        scope: WorkflowScope::Step {
            job: "build".to_owned(),
            step: String::new(),
        },
        layout: WorkflowEnvLayout::Inline {
            env: "IMAGE".to_owned(),
        },
    };
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidLocator { .. })
    ));

    for layout in [
        WorkflowEnvLayout::Inline { env: String::new() },
        WorkflowEnvLayout::Inline {
            env: " IMAGE".to_owned(),
        },
        WorkflowEnvLayout::Inline {
            env: "IMAGE\u{0007}".to_owned(),
        },
        WorkflowEnvLayout::Inline {
            env: "A B".to_owned(),
        },
        WorkflowEnvLayout::Inline {
            env: "1A".to_owned(),
        },
        WorkflowEnvLayout::Inline {
            env: "A=B".to_owned(),
        },
        WorkflowEnvLayout::Inline {
            env: "A$B".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: String::new(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "1A".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "A B".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "A=B".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "A$B".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "IMAGE".to_owned(),
            digest_env: String::new(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "IMAGE".to_owned(),
            digest_env: "IMAGE".to_owned(),
        },
        WorkflowEnvLayout::SplitImageDigest {
            image_env: "IMAGE".to_owned(),
            digest_env: "DIGEST\u{0007}".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: String::new(),
            tag_env: "TAG".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "1REPOSITORY".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: String::new(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: "A=B".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: "A$B".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: String::new(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: "TAG".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "DIGEST".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: "DIGEST".to_owned(),
        },
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env: "REPOSITORY".to_owned(),
            tag_env: "TAG".to_owned(),
            digest_env: "DIGEST\u{0007}".to_owned(),
        },
    ] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Job {
                job: "build".to_owned(),
            },
            layout,
        };
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidLocator { .. })
        ));
    }
}

#[test]
fn rejects_invalid_occurrences_and_observed_values() {
    let mut dependency_lock = lock();
    dependency_lock
        .occurrences
        .push(dependency_lock.occurrences[0].clone());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::DuplicateOccurrence { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].observed = OccurrenceValue {
        raw: String::new(),
        version: None,
        tag: None,
        digest: None,
    };
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidObserved { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].observed.raw = "value\u{0007}".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidObserved { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].observed.tag = Some(String::new());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidObserved { .. })
    ));
}

#[test]
fn rejects_unsafe_occurrence_files_and_fields() {
    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].file = String::new();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].file = "apps/demo/values\u{0007}.yaml".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].file = "../escape.yaml".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidOccurrenceFile { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].proof_basis = Some(String::new());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].artifact = Some(" app".to_owned());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::EmptyField { .. })
    ));
}

#[test]
fn rejects_non_normalized_occurrence_files_and_duplicate_bypass() {
    for file in [
        "./apps/demo/values.yaml",
        "apps//demo/values.yaml",
        "apps/demo/",
        "apps/./demo/values.yaml",
        "apps/../demo/values.yaml",
        "apps\\demo\\values.yaml",
        "/apps/demo/values.yaml",
    ] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].file = file.to_owned();
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidOccurrenceFile { .. })
            ),
            "occurrence file {file:?} must be rejected"
        );
    }

    let mut dependency_lock = lock();
    let mut normalized_duplicate = dependency_lock.occurrences[0].clone();
    normalized_duplicate.file = "./apps/demo/values.yaml".to_owned();
    dependency_lock.occurrences.push(normalized_duplicate);
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidOccurrenceFile { .. })
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn rejects_observed_facets_missing_for_representation_and_pin() {
    let cases = [
        (
            Representation::Version,
            None,
            OccurrenceValue {
                raw: "1.2.3".to_owned(),
                version: None,
                tag: Some("v1.2.3".to_owned()),
                digest: None,
            },
        ),
        (
            Representation::Version,
            None,
            OccurrenceValue {
                raw: "1.2.3".to_owned(),
                version: Some(String::new()),
                tag: None,
                digest: None,
            },
        ),
        (
            Representation::Image,
            Some(PinPolicy::Tag),
            OccurrenceValue {
                raw: "ghcr.io/owner/app".to_owned(),
                version: None,
                tag: None,
                digest: None,
            },
        ),
        (
            Representation::Image,
            Some(PinPolicy::Tag),
            OccurrenceValue {
                raw: String::new(),
                version: None,
                tag: Some("v1.2.3".to_owned()),
                digest: None,
            },
        ),
        (
            Representation::Image,
            Some(PinPolicy::TagAndDigest),
            image_digest_observed("ghcr.io/owner/app", &digest("b")),
        ),
        (
            Representation::Image,
            Some(PinPolicy::TagAndDigest),
            OccurrenceValue {
                raw: "ghcr.io/owner/app:v1.2.3".to_owned(),
                version: None,
                tag: Some("v1.2.3".to_owned()),
                digest: None,
            },
        ),
        (
            Representation::Image,
            Some(PinPolicy::Digest),
            OccurrenceValue {
                raw: "ghcr.io/owner/app".to_owned(),
                version: None,
                tag: None,
                digest: None,
            },
        ),
        (
            Representation::Image,
            Some(PinPolicy::Digest),
            OccurrenceValue {
                raw: String::new(),
                version: None,
                tag: None,
                digest: Some(digest("b")),
            },
        ),
        (
            Representation::Tag,
            Some(PinPolicy::Tag),
            OccurrenceValue {
                raw: "v1.2.3".to_owned(),
                version: Some("1.2.3".to_owned()),
                tag: None,
                digest: None,
            },
        ),
        (
            Representation::Digest,
            Some(PinPolicy::Digest),
            OccurrenceValue {
                raw: "sha256:0000".to_owned(),
                version: None,
                tag: Some("v1.2.3".to_owned()),
                digest: None,
            },
        ),
        (
            Representation::Commit,
            None,
            OccurrenceValue {
                raw: String::new(),
                version: Some("1.2.3".to_owned()),
                tag: None,
                digest: None,
            },
        ),
    ];
    for (representation, pin, observed_value) in cases {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].representation = representation;
        dependency_lock.occurrences[0].pin = pin;
        dependency_lock.occurrences[0].observed = observed_value;
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidObserved { .. })
            ),
            "missing observed facet for {representation:?} with pin {pin:?} must be rejected"
        );
    }
}

#[test]
fn accepts_valid_env_names_and_shell_identifiers() {
    for env in ["IMAGE", "_IMAGE", "image_2", "A1_B2"] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Workflow {},
            layout: WorkflowEnvLayout::Inline {
                env: env.to_owned(),
            },
        };
        dependency_lock
            .validate("demo")
            .unwrap_or_else(|error| panic!("env {env:?} must validate: {error}"));
    }
}

#[test]
fn rejects_malformed_observed_digests() {
    for digest_value in [
        "sha256:xyz".to_owned(),
        "sha256:1234".to_owned(),
        format!("sha256:{}", "A".repeat(64)),
        "md5:00000000000000000000000000000000".to_owned(),
    ] {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].observed.digest = Some(digest_value.clone());
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidObserved { .. })
            ),
            "observed digest {digest_value:?} must be rejected"
        );
    }

    let mut dependency_lock = lock();
    dependency_lock.occurrences[0].observed.digest = Some(digest("c"));
    dependency_lock
        .validate("demo")
        .expect("valid observed digest validates");
}

#[test]
fn rejects_unknown_and_legacy_fields_on_lock_types() {
    let minimal = format!(
        r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"
unexpected = true
"#,
        digest("a")
    );
    assert!(
        toml::from_str::<DependencyLock>(&minimal).is_err(),
        "unknown lock fields must be rejected"
    );

    let artifact = format!(
        r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[artifacts]]
name = "app"
registry = "ghcr.io"
repository = "owner/app"
tag = "v1.2.3"
digest = "{}"
unexpected = true
"#,
        digest("a"),
        digest("b")
    );
    assert!(
        toml::from_str::<DependencyLock>(&artifact).is_err(),
        "unknown artifact fields must be rejected"
    );

    let occurrence_template = |extra: &str| {
        format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "apps/demo/values.yaml"
{extra}adapter = "workflow.image-ref"
adapter_version = 1
representation = "image"
pin = "digest"

[occurrences.locator]
kind = "image-ref-file"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
digest = "{}"
"#,
            digest("a"),
            digest("c")
        )
    };
    let occurrence = occurrence_template("");
    assert!(
        toml::from_str::<DependencyLock>(&occurrence)
            .expect("canonical occurrence parses")
            .validate("demo")
            .is_ok()
    );
    assert!(
        toml::from_str::<DependencyLock>(&occurrence_template("unexpected = true\n")).is_err(),
        "unknown occurrence fields must be rejected"
    );
    for legacy in [
        "manager = \"helm-values\"\n",
        "manager_version = 1\n",
        "codec = \"yaml-scalar\"\n",
        "dependency = \"demo\"\n",
    ] {
        assert!(
            toml::from_str::<DependencyLock>(&occurrence_template(legacy)).is_err(),
            "legacy occurrence field {legacy:?} must be rejected"
        );
    }
    let legacy_observed = occurrence.replace("raw =", "value =");
    assert!(
        toml::from_str::<DependencyLock>(&legacy_observed).is_err(),
        "the legacy observed value field must be rejected"
    );
    let legacy_locator = occurrence.replace("kind = \"image-ref-file\"", "kind = \"yaml\"");
    assert!(
        toml::from_str::<DependencyLock>(&legacy_locator).is_err(),
        "the legacy locator kind must be rejected"
    );
}

#[test]
fn rejects_invalid_proofs() {
    for kind in [
        "",
        "helm",
        "helm.",
        ".helm",
        "helm..render",
        "Helm.render",
        "helm.render-",
        "helm.render_more",
        "helm.render extra",
        "helm--render.chart",
        "helm-.render",
    ] {
        let mut dependency_lock = lock();
        dependency_lock.proofs[0].kind = kind.to_owned();
        assert!(
            matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidProof { .. })
            ),
            "proof kind {kind:?} must be rejected"
        );
    }

    let mut dependency_lock = lock();
    dependency_lock.proofs[0].kind = "kustomize.build.render".to_owned();
    dependency_lock
        .validate("demo")
        .expect("dotted proof kind validates");
    let serialized = dependency_lock.to_toml().expect("serialises");
    assert!(serialized.contains("kind = \"kustomize.build.render\""));

    let mut dependency_lock = lock();
    dependency_lock.proofs[0].basis = " ".to_owned();
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidProof { .. })
    ));

    let mut dependency_lock = lock();
    dependency_lock.proofs[0].result = Some(String::new());
    assert!(matches!(
        dependency_lock.validate("demo"),
        Err(DependencyLockError::InvalidProof { .. })
    ));
}

#[test]
fn rejects_unknown_fields_on_nested_lock_types() {
    let lock_text = |locator: &str| {
        format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "a.yaml"
adapter = "workflow.image-env.inline"
adapter_version = 1
representation = "image"
pin = "tag"

[occurrences.locator]
{locator}

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
"#,
            digest("a")
        )
    };
    let valid_locator = r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#;
    toml::from_str::<DependencyLock>(&lock_text(valid_locator))
        .expect("valid nested lock parses")
        .validate("demo")
        .expect("valid nested lock validates");

    for invalid_locator in [
        r#"kind = "workflow-env"
extra = true

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#,
        r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "job"
job = "build"
extra = true

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#,
        r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE"
extra = true"#,
    ] {
        assert!(
            toml::from_str::<DependencyLock>(&lock_text(invalid_locator)).is_err(),
            "nested unknown field must be rejected: {invalid_locator}"
        );
    }

    assert!(
        toml::from_str::<WorkflowScope>("kind = \"workflow\"\nextra = true\n").is_err(),
        "workflow scope must reject unknown fields"
    );
    assert!(
        toml::from_str::<WorkflowEnvLayout>("kind = \"inline\"\nenv = \"IMAGE\"\nextra = true\n")
            .is_err(),
        "workflow layout must reject unknown fields"
    );
    assert!(
        toml::from_str::<OccurrenceLocator>("kind = \"image-ref-file\"\nextra = true\n").is_err(),
        "locator must reject unknown fields"
    );
}

#[test]
fn serializes_workflow_scope_struct_variant() {
    let scope = WorkflowScope::Workflow {};
    let text = toml::to_string(&scope).expect("serialises");
    assert!(text.contains("kind = \"workflow\""), "{text}");
    let parsed: WorkflowScope = toml::from_str(&text).expect("parses");
    assert_eq!(parsed, scope);
}

#[test]
fn serializes_dotted_proof_kind() {
    let dependency_lock = lock();
    let text = dependency_lock.to_toml().expect("serialises");
    assert!(text.contains("kind = \"helm.render\""), "{text}");
    let parsed: DependencyLock = toml::from_str(&text).expect("parses");
    assert_eq!(parsed, dependency_lock);
}

#[test]
fn builds_lock_paths_and_loads_files() {
    assert_eq!(
        DependencyLock::path_for("revendor/locks", "demo"),
        "revendor/locks/demo.toml"
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("demo.toml");
    let dependency_lock = lock();
    std::fs::write(&path, dependency_lock.to_toml().expect("serialises")).expect("writes lock");
    let loaded = DependencyLock::load(&path, "demo").expect("loads lock");
    assert_eq!(loaded, dependency_lock);
    assert!(
        DependencyLock::load(&path, "other").is_err(),
        "a lock loaded for another dependency must be rejected"
    );
}
