//! Artifact Hub image annotation adapter for `Chart.yaml`.

use crate::adapters::staging;
use crate::adapters::yaml;
use crate::edit::{EditOutcome, EditSet, SpanEdit};
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};
use crate::yaml::{
    BlockScalarNode, BlockScalarStyle, Mapping, Node, NodeKind, ScalarNode, YamlDocument, YamlPath,
};

/// One image entry update inside an Artifact Hub images annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmArtifactHubImageEntry {
    /// Unique `name` field of the entry in the annotation list/map.
    pub entry_name: String,
    /// Expected canonical repository (any Docker Hub spelling is normalized).
    pub expected_repository: String,
    /// Desired tag/digest pin policy.
    pub update: ImageUpdate,
}

/// A request to update one image entry in a chart's Artifact Hub images
/// annotation block scalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmArtifactHubImageRequest {
    /// Repository-relative `Chart.yaml` path used in diagnostics.
    pub file: String,
    /// YAML path to the block scalar annotation, for example
    /// `annotations["artifacthub.io/images"]`.
    pub annotation_path: YamlPath,
    /// Unique entry `name`.
    pub entry_name: String,
    /// Expected canonical repository.
    pub expected_repository: String,
    /// Desired tag/digest pin policy.
    pub update: ImageUpdate,
}

impl HelmArtifactHubImageRequest {
    /// Builds a request for the conventional root `annotations` path.
    #[must_use]
    pub fn chart_annotations(
        file: impl Into<String>,
        entry_name: impl Into<String>,
        expected_repository: impl Into<String>,
        update: ImageUpdate,
    ) -> Self {
        Self {
            file: file.into(),
            annotation_path: YamlPath::new(["annotations", "artifacthub.io/images"]),
            entry_name: entry_name.into(),
            expected_repository: expected_repository.into(),
            update,
        }
    }

    /// Builds a request for a `metadata.annotations` path.
    #[must_use]
    pub fn metadata_annotations(
        file: impl Into<String>,
        entry_name: impl Into<String>,
        expected_repository: impl Into<String>,
        update: ImageUpdate,
    ) -> Self {
        Self {
            file: file.into(),
            annotation_path: YamlPath::new(["metadata", "annotations", "artifacthub.io/images"]),
            entry_name: entry_name.into(),
            expected_repository: expected_repository.into(),
            update,
        }
    }
}

/// Typed values observed by [`helm_artifacthub_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmArtifactHubImageObserved {
    /// YAML path of the outer block scalar annotation.
    pub annotation_locator: String,
    /// Entry `name`.
    pub entry_name: String,
    /// Image reference before the edit.
    pub before: OciReference,
    /// Image reference after the edit.
    pub after: OciReference,
}

/// A request to update multiple entries in one Artifact Hub images annotation.
///
/// Stage multiple entries together when their lines live in the same outer
/// block scalar so edits are composed against one immutable source snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmArtifactHubImagesRequest {
    /// Repository-relative `Chart.yaml` path used in diagnostics.
    pub file: String,
    /// YAML path to the block scalar annotation.
    pub annotation_path: YamlPath,
    /// Entries to update in the same annotation block.
    pub updates: Vec<HelmArtifactHubImageEntry>,
}

/// Typed values observed by [`helm_artifacthub_images`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmArtifactHubImagesObserved {
    /// YAML path of the outer block scalar annotation.
    pub annotation_locator: String,
    /// Observed updates in request order.
    pub entries: Vec<HelmArtifactHubImageObserved>,
}

/// Updates one image entry in an Artifact Hub images block scalar annotation.
///
/// Only the scalar image token inside the selected inner entry changes;
/// block-scalar style, indentation, comments, and all other entries remain
/// byte-for-byte intact. Multiple entries in the same block should be edited
/// together with [`helm_artifacthub_images`].
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic when the annotation is missing or not a
/// literal block scalar, the entry is missing/duplicated, the repository does
/// not match, the update violates the pin policy, or the YAML shape is
/// unsupported.
pub fn helm_artifacthub_image(
    source: &str,
    request: &HelmArtifactHubImageRequest,
) -> Result<EditOutcome<HelmArtifactHubImageObserved>, LiveError> {
    let update = ArtifactHubUpdate {
        entry_name: &request.entry_name,
        expected_repository: &request.expected_repository,
        update: &request.update,
    };
    let (seen, edit_set) =
        run_artifacthub(source, &request.file, &request.annotation_path, [update])?;
    let observed = seen.into_iter().next().ok_or_else(|| {
        LiveError::new(
            &request.file,
            request.annotation_path.to_string(),
            "one observed Artifact Hub image entry",
            "no entries were observed",
        )
    })?;
    Ok(EditOutcome {
        observed,
        edits: edit_set,
    })
}

/// Updates multiple image entries in one Artifact Hub images block scalar.
///
/// The edits are staged together over one immutable source snapshot and
/// verified by reparsing the outer chart and inner annotation document.
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic for any individual entry failure,
/// duplicate/overlapping targets, or unsupported YAML shapes.
pub fn helm_artifacthub_images(
    source: &str,
    request: &HelmArtifactHubImagesRequest,
) -> Result<EditOutcome<HelmArtifactHubImagesObserved>, LiveError> {
    let updates = request.updates.iter().map(|entry| ArtifactHubUpdate {
        entry_name: &entry.entry_name,
        expected_repository: &entry.expected_repository,
        update: &entry.update,
    });
    let (entries, edit_set) =
        run_artifacthub(source, &request.file, &request.annotation_path, updates)?;
    Ok(EditOutcome {
        observed: HelmArtifactHubImagesObserved {
            annotation_locator: request.annotation_path.to_string(),
            entries,
        },
        edits: edit_set,
    })
}

struct ArtifactHubUpdate<'entry> {
    entry_name: &'entry str,
    expected_repository: &'entry str,
    update: &'entry ImageUpdate,
}

fn run_artifacthub<'entry>(
    source: &str,
    file: &str,
    annotation_path: &YamlPath,
    updates: impl IntoIterator<Item = ArtifactHubUpdate<'entry>>,
) -> Result<(Vec<HelmArtifactHubImageObserved>, EditSet), LiveError> {
    let annotation_locator = annotation_path.to_string();
    let document = yaml::parse_yaml(file, &annotation_locator, source)?;
    let block = document.block_scalar_at(annotation_path).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            &annotation_locator,
            "literal block scalar (|) Artifact Hub images annotation",
            error,
        )
    })?;
    if block.style != BlockScalarStyle::Literal {
        return Err(LiveError::new(
            file,
            &annotation_locator,
            "literal block scalar (|) Artifact Hub images annotation",
            "folded block scalar (>)",
        ));
    }
    let inner = YamlDocument::parse(&block.value).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            &annotation_locator,
            "valid inner YAML Artifact Hub images list or mapping",
            error,
        )
    })?;
    let mut edits = Vec::new();
    let mut observed = Vec::new();
    for update in updates {
        let inner_locator = format!("{annotation_locator}[{}]", update.entry_name);
        let scalar = locate_entry_image(&inner, file, &inner_locator, update.entry_name)?;
        let before = OciReference::parse(&scalar.value).map_err(|error| {
            LiveError::new(
                file,
                &inner_locator,
                "complete OCI image reference",
                error.to_string(),
            )
        })?;
        let expected = OciReference::parse(update.expected_repository).map_err(|error| {
            LiveError::new(
                file,
                &inner_locator,
                format!(
                    "expected artifact repository {:?}",
                    update.expected_repository
                ),
                error.to_string(),
            )
        })?;
        if before.canonical_repository() != expected.canonical_repository() {
            return Err(LiveError::new(
                file,
                &inner_locator,
                format!("canonical repository {:?}", expected.canonical_repository()),
                format!("{:?}", before.canonical_repository()),
            ));
        }
        let after = staging::updated_image(file, &inner_locator, &before, update.update)?;
        let replacement = after.render_full();
        if let Some(inner_edit) =
            yaml::scalar_edit(&inner, file, &inner_locator, &scalar, &replacement)?
        {
            let outer_span = block.map_inner_span(inner_edit.span).map_err(|error| {
                yaml::yaml_diagnostic(
                    file,
                    &annotation_locator,
                    "mappable inner scalar span",
                    error,
                )
            })?;
            edits.push(SpanEdit::new(outer_span, inner_edit.replacement));
        }
        observed.push(HelmArtifactHubImageObserved {
            annotation_locator: annotation_locator.clone(),
            entry_name: update.entry_name.to_owned(),
            before,
            after,
        });
    }
    let edit_set = staging::stage_edits(file, &annotation_locator, source, edits)?;
    let edited = staging::apply_verified(file, &annotation_locator, &edit_set)?;
    verify_artifacthub(
        file,
        &annotation_locator,
        annotation_path,
        &edited,
        &observed,
    )?;
    Ok((observed, edit_set))
}

fn required_entry<'a>(
    mapping: &'a Mapping,
    key: &str,
    file: &str,
    locator: &str,
    expected: &str,
) -> Result<&'a Node, LiveError> {
    let Some(entry) = mapping.entry(key) else {
        return Err(LiveError::new(file, locator, expected, "missing"));
    };
    if entry.merge {
        return Err(LiveError::new(
            file,
            locator,
            "ordinary mapping entry",
            "merge key <<",
        ));
    }
    Ok(&entry.value)
}

fn locate_entry_image(
    inner: &YamlDocument<'_>,
    file: &str,
    inner_locator: &str,
    entry_name: &str,
) -> Result<ScalarNode, LiveError> {
    let root = inner.root_node();
    match &root.kind {
        NodeKind::Sequence(_) => locate_sequence_entry_image(root, file, inner_locator, entry_name),
        NodeKind::Mapping(_) => locate_mapping_entry_image(root, file, inner_locator, entry_name),
        NodeKind::Flow => Err(LiveError::new(
            file,
            inner_locator,
            "block sequence or mapping in Artifact Hub annotation",
            "flow-style collection",
        )),
        other => Err(LiveError::new(
            file,
            inner_locator,
            "block sequence or mapping in Artifact Hub annotation",
            yaml::node_kind_name(other).to_owned(),
        )),
    }
}

fn locate_sequence_entry_image(
    root: &Node,
    file: &str,
    inner_locator: &str,
    entry_name: &str,
) -> Result<ScalarNode, LiveError> {
    let sequence = yaml::expect_sequence(root, file, inner_locator)?;
    let mut matches: Vec<&Node> = Vec::new();
    for (index, item) in sequence.items.iter().enumerate() {
        let item_locator = format!("{inner_locator}[{index}]");
        let mapping = yaml::expect_mapping(item, file, &item_locator)?;
        let Some(name_entry) = mapping.entry("name") else {
            continue;
        };
        if name_entry.merge {
            return Err(LiveError::new(
                file,
                format!("{item_locator}.name"),
                "ordinary Artifact Hub entry name",
                "merge key <<",
            ));
        }
        let name_locator = format!("{item_locator}.name");
        let name = yaml::scalar_from_node(&name_entry.value, file, &name_locator)?;
        if name.value == entry_name {
            matches.push(item);
        }
    }
    match matches.as_slice() {
        [] => Err(LiveError::new(
            file,
            inner_locator,
            format!("one Artifact Hub entry named {entry_name:?}"),
            "missing entry",
        )),
        [item] => {
            let mapping = yaml::expect_mapping(item, file, inner_locator)?;
            let image_locator = format!("{inner_locator}.image");
            let image_node = required_entry(
                mapping,
                "image",
                file,
                &image_locator,
                "image field in Artifact Hub entry",
            )?;
            yaml::scalar_from_node(image_node, file, &image_locator)
        }
        _ => Err(LiveError::new(
            file,
            inner_locator,
            format!("exactly one Artifact Hub entry named {entry_name:?}"),
            format!("{} duplicate entries", matches.len()),
        )),
    }
}

fn locate_mapping_entry_image(
    root: &Node,
    file: &str,
    inner_locator: &str,
    entry_name: &str,
) -> Result<ScalarNode, LiveError> {
    let mapping = yaml::expect_mapping(root, file, inner_locator)?;
    let entries: Vec<_> = mapping
        .entries
        .iter()
        .filter(|entry| entry.key == entry_name)
        .collect();
    match entries.as_slice() {
        [] => Err(LiveError::new(
            file,
            inner_locator,
            format!("one Artifact Hub entry named {entry_name:?}"),
            "missing entry",
        )),
        [entry] => {
            if entry.merge {
                return Err(LiveError::new(
                    file,
                    inner_locator,
                    "ordinary Artifact Hub entry",
                    "merge key <<",
                ));
            }
            match &entry.value.kind {
                NodeKind::Mapping(_) => {
                    let nested = yaml::expect_mapping(&entry.value, file, inner_locator)?;
                    let image_locator = format!("{inner_locator}.image");
                    let image_node = required_entry(
                        nested,
                        "image",
                        file,
                        &image_locator,
                        "image field in Artifact Hub entry mapping",
                    )?;
                    yaml::scalar_from_node(image_node, file, &image_locator)
                }
                _ => yaml::scalar_from_node(&entry.value, file, inner_locator),
            }
        }
        _ => Err(LiveError::new(
            file,
            inner_locator,
            format!("exactly one Artifact Hub entry named {entry_name:?}"),
            format!("{} duplicate entries", entries.len()),
        )),
    }
}

fn verify_artifacthub(
    file: &str,
    annotation_locator: &str,
    annotation_path: &YamlPath,
    edited: &str,
    observed: &[HelmArtifactHubImageObserved],
) -> Result<(), LiveError> {
    let document = YamlDocument::parse(edited).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            annotation_locator,
            "post-edit valid outer YAML document",
            error,
        )
    })?;
    let block: BlockScalarNode = document.block_scalar_at(annotation_path).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            annotation_locator,
            "post-edit literal block scalar annotation",
            error,
        )
    })?;
    if block.style != BlockScalarStyle::Literal {
        return Err(LiveError::new(
            file,
            annotation_locator,
            "post-edit literal block scalar annotation",
            "folded block scalar",
        ));
    }
    let inner = YamlDocument::parse(&block.value).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            annotation_locator,
            "post-edit valid inner YAML document",
            error,
        )
    })?;
    for entry in observed {
        let locator = format!("{annotation_locator}[{}]", entry.entry_name);
        let scalar = locate_entry_image(&inner, file, &locator, &entry.entry_name)?;
        let expected = entry.after.render_full();
        if scalar.value != expected {
            return Err(LiveError::new(
                file,
                locator,
                format!("post-edit image reference {expected:?}"),
                format!("{:?}", scalar.value),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HelmArtifactHubImageEntry, HelmArtifactHubImageRequest, HelmArtifactHubImagesRequest,
    };
    use crate::digest::Digest;
    use crate::oci::{ImageTag, ImageUpdate};
    use crate::yaml::YamlPath;

    const DIGEST_OLD: &str =
        "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";
    const DIGEST_NEW: &str =
        "sha256:3333333333333333333333333333333333333333333333333333333333333333";

    fn tag(value: &str) -> ImageTag {
        ImageTag::parse(value).expect("tag")
    }

    fn digest(value: &str) -> Digest {
        Digest::parse(value).expect("digest")
    }

    const IMMICH_CHART: &str = "\
apiVersion: v2
name: immich
description: >-
  Self-hosted Immich on Kubernetes.
type: application
version: 0.1.0
# renovate: datasource=github-releases depName=immich-app/immich
appVersion: \"v3.4.3\"
annotations:
  artifacthub.io/license: AGPL-3.0-only
  # Default images; overridden when image.tag/image.registry change. Pinned
  # versions only, per the Helm image best practice. The machine learning image
  # supports hardware-acceleration tag suffixes (-cuda, -rocm, -openvino,
  # -armnn, -rknn); the annotation lists the CPU defaults.
  # https://immich.app/docs/features/ml-hardware-acceleration
  artifacthub.io/images: |
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:v3.1.0
    - name: immich-machine-learning
      # keep this inline comment
      image: ghcr.io/immich-app/immich-machine-learning:v3.1.0 # pinned
  artifacthub.io/links: |-
    - name: Kubernetes install guide
      url: https://immich.app/docs/install/kubernetes
";

    #[test]
    fn updates_artifacthub_image_preserving_block_style_and_comments() {
        let expected = IMMICH_CHART.replace("immich-server:v3.1.0", "immich-server:v3.2.0");
        let request = HelmArtifactHubImageRequest::chart_annotations(
            "immich/Chart.yaml",
            "immich-server",
            "ghcr.io/immich-app/immich-server",
            ImageUpdate::tag_only(tag("v3.2.0")),
        );
        let outcome =
            super::helm_artifacthub_image(IMMICH_CHART, &request).expect("artifacthub edit");
        assert_eq!(outcome.observed.entry_name, "immich-server");
        assert_eq!(
            outcome.observed.before.render_full(),
            "ghcr.io/immich-app/immich-server:v3.1.0"
        );
        assert_eq!(
            outcome.observed.after.render_full(),
            "ghcr.io/immich-app/immich-server:v3.2.0"
        );
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn updates_multiple_entries_in_one_block_together() {
        let expected = IMMICH_CHART
            .replace(
                "immich-server:v3.1.0",
                &format!("immich-server:v3.2.0@{DIGEST_NEW}"),
            )
            .replace(
                "ghcr.io/immich-app/immich-machine-learning:v3.1.0",
                "ghcr.io/immich-app/immich-machine-learning:v3.2.1",
            );
        let request = HelmArtifactHubImagesRequest {
            file: "immich/Chart.yaml".to_owned(),
            annotation_path: YamlPath::new(["annotations", "artifacthub.io/images"]),
            updates: vec![
                HelmArtifactHubImageEntry {
                    entry_name: "immich-server".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-server".to_owned(),
                    update: ImageUpdate::tag_and_digest(tag("v3.2.0"), digest(DIGEST_NEW)),
                },
                HelmArtifactHubImageEntry {
                    entry_name: "immich-machine-learning".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-machine-learning".to_owned(),
                    update: ImageUpdate::tag_only(tag("v3.2.1")),
                },
            ],
        };
        let outcome = super::helm_artifacthub_images(IMMICH_CHART, &request).expect("batch edit");
        assert_eq!(outcome.observed.entries.len(), 2);
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(outcome.edits.edits().len(), 2);
    }

    #[test]
    fn artifacthub_supports_crlf_and_nested_map_shape() {
        let source = "annotations:\r\n  artifacthub.io/images: |-\r\n    - name: app\r\n      image: ghcr.io/org/app:v1.0.0 # keep\r\n";
        let expected = source.replace("ghcr.io/org/app:v1.0.0", "ghcr.io/org/app:v1.1.0");
        let request = HelmArtifactHubImageRequest::chart_annotations(
            "app/Chart.yaml",
            "app",
            "ghcr.io/org/app",
            ImageUpdate::tag_only(tag("v1.1.0")),
        );
        let outcome = super::helm_artifacthub_image(source, &request).expect("crlf artifacthub");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let map_source = "\
annotations:
  metadata.annotations[artifacthub.io/images]: |-
    app:
      image: ghcr.io/org/app:v1.0.0
";
        let request = HelmArtifactHubImageRequest {
            file: "app/Chart.yaml".to_owned(),
            annotation_path: YamlPath::new([
                "annotations",
                "metadata.annotations[artifacthub.io/images]",
            ]),
            entry_name: "app".to_owned(),
            expected_repository: "ghcr.io/org/app".to_owned(),
            update: ImageUpdate::tag_only(tag("v1.1.0")),
        };
        let outcome = super::helm_artifacthub_image(map_source, &request).expect("map shape");
        assert_eq!(
            outcome.apply().expect("apply"),
            map_source.replace("v1.0.0", "v1.1.0")
        );
    }

    #[test]
    fn artifacthub_rejects_missing_duplicate_wrong_repo_and_unsupported_shapes() {
        let base = HelmArtifactHubImageRequest::chart_annotations(
            "immich/Chart.yaml",
            "immich-server",
            "ghcr.io/immich-app/immich-server",
            ImageUpdate::tag_only(tag("v3.2.0")),
        );
        let missing_annotation = "apiVersion: v2\nname: immich\n";
        let error = super::helm_artifacthub_image(missing_annotation, &base)
            .expect_err("missing annotation");
        assert!(error.locator.contains("artifacthub.io/images"));

        let folded = "\
annotations:
  artifacthub.io/images: >-
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:v3.1.0
";
        let error = super::helm_artifacthub_image(folded, &base).expect_err("folded rejected");
        assert_eq!(error.actual, "folded block scalar (>)");

        let plain_annotation = "annotations:\n  artifacthub.io/images: not-a-block\n";
        let error =
            super::helm_artifacthub_image(plain_annotation, &base).expect_err("plain rejected");
        assert!(error.actual.contains("scalar"));

        let duplicate = "\
annotations:
  artifacthub.io/images: |
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:v3.1.0
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:v3.2.0
";
        let error =
            super::helm_artifacthub_image(duplicate, &base).expect_err("duplicate rejected");
        assert!(error.actual.contains("duplicate entries"));

        let missing_entry = "\
annotations:
  artifacthub.io/images: |
    - name: other
      image: ghcr.io/immich-app/immich-server:v3.1.0
";
        let error = super::helm_artifacthub_image(missing_entry, &base).expect_err("missing entry");
        assert_eq!(error.actual, "missing entry");

        let wrong_repo = "\
annotations:
  artifacthub.io/images: |
    - name: immich-server
      image: ghcr.io/other/app:v3.1.0
";
        let error = super::helm_artifacthub_image(wrong_repo, &base).expect_err("wrong repo");
        assert_eq!(
            error.expected,
            "canonical repository \"ghcr.io/immich-app/immich-server\""
        );
        assert_eq!(error.actual, "\"ghcr.io/other/app\"");

        let expression = "\
annotations:
  artifacthub.io/images: |
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:${{ version }}
";
        let error =
            super::helm_artifacthub_image(expression, &base).expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let digest_pinned = format!(
            "\
annotations:
  artifacthub.io/images: |
    - name: immich-server
      image: ghcr.io/immich-app/immich-server:v3.1.0@{DIGEST_OLD}
"
        );
        let error = super::helm_artifacthub_image(&digest_pinned, &base)
            .expect_err("digest removal denied");
        assert!(
            error
                .actual
                .contains("tag-only update would remove embedded digest")
        );
    }

    #[test]
    fn artifacthub_docker_hub_expected_repository_is_canonicalized() {
        let source = "\
annotations:
  artifacthub.io/images: |
    - name: app
      image: busybox:1.37.0
";
        let request = HelmArtifactHubImageRequest::chart_annotations(
            "app/Chart.yaml",
            "app",
            "docker.io/library/busybox",
            ImageUpdate::tag_only(tag("1.38.0")),
        );
        let outcome =
            super::helm_artifacthub_image(source, &request).expect("canonical repo match");
        assert_eq!(
            outcome.apply().expect("apply"),
            source.replace("1.37.0", "1.38.0")
        );
    }

    #[test]
    fn artifacthub_noop_returns_empty_edits_and_observed_before_after() {
        let request = HelmArtifactHubImageRequest::chart_annotations(
            "immich/Chart.yaml",
            "immich-server",
            "ghcr.io/immich-app/immich-server",
            ImageUpdate::tag_only(tag("v3.1.0")),
        );
        let outcome = super::helm_artifacthub_image(IMMICH_CHART, &request).expect("noop edit");
        assert_eq!(outcome.edits.edits(), []);
        assert_eq!(
            outcome.observed.before.render_full(),
            "ghcr.io/immich-app/immich-server:v3.1.0"
        );
        assert_eq!(outcome.observed.after, outcome.observed.before);
        assert_eq!(outcome.apply().expect("apply"), IMMICH_CHART);

        let batch = HelmArtifactHubImagesRequest {
            file: "immich/Chart.yaml".to_owned(),
            annotation_path: YamlPath::new(["annotations", "artifacthub.io/images"]),
            updates: vec![
                HelmArtifactHubImageEntry {
                    entry_name: "immich-server".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-server".to_owned(),
                    update: ImageUpdate::tag_only(tag("v3.1.0")),
                },
                HelmArtifactHubImageEntry {
                    entry_name: "immich-machine-learning".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-machine-learning".to_owned(),
                    update: ImageUpdate::tag_only(tag("v3.2.1")),
                },
            ],
        };
        let expected = IMMICH_CHART.replace(
            "ghcr.io/immich-app/immich-machine-learning:v3.1.0",
            "ghcr.io/immich-app/immich-machine-learning:v3.2.1",
        );
        let outcome =
            super::helm_artifacthub_images(IMMICH_CHART, &batch).expect("partial noop batch");
        assert_eq!(outcome.observed.entries.len(), 2);
        assert_eq!(outcome.edits.edits().len(), 1);
        assert_eq!(
            outcome.observed.entries[0].before.render_full(),
            outcome.observed.entries[0].after.render_full()
        );
        assert_eq!(
            outcome.observed.entries[1].after.render_full(),
            "ghcr.io/immich-app/immich-machine-learning:v3.2.1"
        );
        assert_eq!(outcome.apply().expect("apply"), expected);

        let all_noop = HelmArtifactHubImagesRequest {
            file: "immich/Chart.yaml".to_owned(),
            annotation_path: YamlPath::new(["annotations", "artifacthub.io/images"]),
            updates: vec![
                HelmArtifactHubImageEntry {
                    entry_name: "immich-server".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-server".to_owned(),
                    update: ImageUpdate::tag_only(tag("v3.1.0")),
                },
                HelmArtifactHubImageEntry {
                    entry_name: "immich-machine-learning".to_owned(),
                    expected_repository: "ghcr.io/immich-app/immich-machine-learning".to_owned(),
                    update: ImageUpdate::tag_only(tag("v3.1.0")),
                },
            ],
        };
        let outcome =
            super::helm_artifacthub_images(IMMICH_CHART, &all_noop).expect("all noop batch");
        assert_eq!(outcome.edits.edits(), []);
        assert_eq!(outcome.observed.entries.len(), 2);
        assert_eq!(outcome.apply().expect("apply"), IMMICH_CHART);
    }

    #[test]
    fn artifacthub_rejects_root_merge_anchor_and_preserves_scalar_diagnostics() {
        let merge_source = "\
annotations:
  artifacthub.io/images: |
    base: &b
      other:
        image: ghcr.io/other/app:v1.0.0
    app:
      image: ghcr.io/org/app:v1.0.0
    <<: *b
";
        let merge_request = HelmArtifactHubImageRequest {
            file: "app/Chart.yaml".to_owned(),
            annotation_path: YamlPath::new(["annotations", "artifacthub.io/images"]),
            entry_name: "app".to_owned(),
            expected_repository: "ghcr.io/org/app".to_owned(),
            update: ImageUpdate::tag_only(tag("v1.1.0")),
        };
        let error =
            super::helm_artifacthub_image(merge_source, &merge_request).expect_err("merge root");
        assert!(error.actual.contains("merge key"), "{error}");

        let anchored_source = "\
annotations:
  artifacthub.io/images: |
    &images
    app:
      image: ghcr.io/org/app:v1.0.0
";
        let error = super::helm_artifacthub_image(anchored_source, &merge_request)
            .expect_err("anchored root");
        assert!(error.actual.contains("anchored node &images"), "{error}");

        let anchored_scalar = "\
annotations:
  artifacthub.io/images: |
    app: &img ghcr.io/org/app:v1.0.0
";
        let error = super::helm_artifacthub_image(anchored_scalar, &merge_request)
            .expect_err("anchored entry scalar");
        assert!(error.expected.contains("unanchored"), "{error}");
        assert!(error.actual.contains("anchored node &img"), "{error}");

        let expression_scalar = "\
annotations:
  artifacthub.io/images: |
    app: ${{ env.IMAGE }}
";
        let error = super::helm_artifacthub_image(expression_scalar, &merge_request)
            .expect_err("expression entry scalar");
        assert!(error.expected.contains("expression"), "{error}");
    }
}
