//! Closed semantic adapters for live hand-maintained files.
//!
//! Each adapter parses the current file, verifies one unambiguous target and
//! its expected shape, returns typed observed values plus exact span edits,
//! and re-parses the staged result before returning the outcome.

mod helm;
mod image_ref;
mod workflow;

pub use helm::{
    HelmArtifactHubImageEntry, HelmArtifactHubImageObserved, HelmArtifactHubImageRequest,
    HelmArtifactHubImagesObserved, HelmArtifactHubImagesRequest, HelmChartAppVersionObserved,
    HelmChartAppVersionRequest, HelmValuesImageObserved, HelmValuesImageRequest,
    HelmValuesVersionObserved, HelmValuesVersionRequest, helm_artifacthub_image,
    helm_artifacthub_images, helm_chart_app_version, helm_values_image, helm_values_version,
};
pub use image_ref::{ImageRefFileObserved, ImageRefFileRequest, image_ref_file};
pub use workflow::{
    WorkflowEnvLayout, WorkflowEnvScope, WorkflowImageEnvObserved, WorkflowImageEnvRequest,
    workflow_image_env,
};

use std::fmt::Display;

use crate::edit::{EditSet, SpanEdit};
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};
use crate::validation::contains_expression;
use crate::yaml::{Mapping, Node, NodeKind, ScalarNode, Sequence, YamlDocument};

pub(crate) fn parse_yaml<'a>(
    file: &str,
    locator: &str,
    source: &'a str,
) -> Result<YamlDocument<'a>, LiveError> {
    YamlDocument::parse(source).map_err(|error| {
        LiveError::new(
            file,
            locator,
            "valid supported YAML without duplicate keys or ambiguous constructs",
            error.to_string(),
        )
    })
}

pub(crate) fn expect_mapping<'a>(
    node: &'a Node,
    file: &str,
    locator: &str,
) -> Result<&'a Mapping, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored mapping",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Mapping(mapping) => {
            if mapping.has_merge {
                return Err(LiveError::new(
                    file,
                    locator,
                    "a mapping without merge keys",
                    "mapping contains merge key <<",
                ));
            }
            Ok(mapping)
        }
        kind => Err(LiveError::new(
            file,
            locator,
            "mapping",
            node_kind_name(kind),
        )),
    }
}

pub(crate) fn expect_sequence<'a>(
    node: &'a Node,
    file: &str,
    locator: &str,
) -> Result<&'a Sequence, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored sequence",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Sequence(sequence) => Ok(sequence),
        kind => Err(LiveError::new(
            file,
            locator,
            "sequence",
            node_kind_name(kind),
        )),
    }
}

pub(crate) fn child<'a>(
    node: &'a Node,
    file: &str,
    parent_locator: &str,
    child_locator: &str,
    key: &str,
) -> Result<&'a Node, LiveError> {
    let mapping = expect_mapping(node, file, parent_locator)?;
    if mapping.has_merge {
        return Err(LiveError::new(
            file,
            parent_locator,
            "mapping without merge keys",
            "mapping contains merge key <<",
        ));
    }
    let Some(entry) = mapping.entry(key) else {
        return Err(LiveError::new(
            file,
            child_locator,
            format!("mapping key {key:?}"),
            "missing",
        ));
    };
    if entry.merge {
        return Err(LiveError::new(
            file,
            child_locator,
            "ordinary mapping key",
            "merge key <<",
        ));
    }
    Ok(&entry.value)
}

pub(crate) fn optional_child<'a>(
    node: &'a Node,
    file: &str,
    parent_locator: &str,
    key: &str,
) -> Result<Option<&'a Node>, LiveError> {
    let mapping = expect_mapping(node, file, parent_locator)?;
    if mapping.has_merge {
        return Err(LiveError::new(
            file,
            parent_locator,
            "mapping without merge keys",
            "mapping contains merge key <<",
        ));
    }
    let Some(entry) = mapping.entry(key) else {
        return Ok(None);
    };
    if entry.merge {
        return Err(LiveError::new(
            file,
            parent_locator,
            "ordinary mapping key",
            "merge key <<",
        ));
    }
    Ok(Some(&entry.value))
}

pub(crate) fn scalar_from_node(
    node: &Node,
    file: &str,
    locator: &str,
) -> Result<ScalarNode, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored plain or quoted scalar",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Scalar(data) => {
            if contains_expression(&data.value) {
                return Err(LiveError::new(
                    file,
                    locator,
                    "a literal scalar without template/expression syntax",
                    format!("expression value {:?}", data.value),
                ));
            }
            Ok(ScalarNode {
                value: data.value.clone(),
                style: data.style,
                raw_span: data.raw_span,
                value_span: data.value_span,
            })
        }
        kind => Err(LiveError::new(
            file,
            locator,
            "plain or quoted scalar",
            node_kind_name(kind),
        )),
    }
}

pub(crate) const fn node_kind_name(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Mapping(_) => "mapping",
        NodeKind::Sequence(_) => "sequence",
        NodeKind::Scalar(_) => "scalar",
        NodeKind::BlockScalar(_) => "block scalar",
        NodeKind::Flow => "flow-style collection",
        NodeKind::Null => "null",
        NodeKind::Alias => "alias",
        NodeKind::Tagged => "tagged node",
    }
}

pub(crate) fn stage_edits(
    file: &str,
    locator: &str,
    source: &str,
    edits: Vec<SpanEdit>,
) -> Result<EditSet, LiveError> {
    EditSet::new(source, edits).map_err(|error| {
        LiveError::new(
            file,
            locator,
            "non-overlapping in-bounds span edits",
            error.to_string(),
        )
    })
}

pub(crate) fn apply_verified(
    file: &str,
    locator: &str,
    edits: &EditSet,
) -> Result<String, LiveError> {
    edits.apply_verified().map_err(|error| {
        LiveError::new(
            file,
            locator,
            "edits changing only the intended spans",
            error.to_string(),
        )
    })
}

pub(crate) fn updated_image(
    file: &str,
    locator: &str,
    current: &OciReference,
    update: &ImageUpdate,
) -> Result<OciReference, LiveError> {
    current.apply_update(update).map_err(|error| {
        LiveError::new(
            file,
            locator,
            format!("{} image shape", update.shape_name()),
            error.to_string(),
        )
    })
}

pub(crate) fn yaml_diagnostic(
    file: &str,
    locator: &str,
    expected: impl Into<String>,
    error: impl Display,
) -> LiveError {
    LiveError::new(file, locator, expected, error.to_string())
}

pub(crate) fn scalar_edit(
    document: &YamlDocument<'_>,
    file: &str,
    locator: &str,
    scalar: &ScalarNode,
    new_value: &str,
) -> Result<Option<SpanEdit>, LiveError> {
    if scalar.value == new_value {
        return Ok(None);
    }
    let path = crate::yaml::YamlPath::new([locator]);
    document
        .replace_scalar_edit(&path, scalar, new_value)
        .map(Some)
        .map_err(|error| yaml_diagnostic(file, locator, "replaceable scalar value", error))
}

#[cfg(test)]
mod tests {
    use super::optional_child;
    use crate::yaml::YamlDocument;

    #[test]
    fn optional_child_rejects_merge_and_anchored_mappings() {
        let merge = YamlDocument::parse("base: &b\n  x: 1\n<<: *b\ny: 2\n").expect("parse");
        let error = optional_child(merge.root_node(), "file.yaml", "<root>", "y")
            .expect_err("merge mapping rejected");
        assert!(error.actual.contains("merge key"), "{error}");

        let anchored = YamlDocument::parse("&root\nx: 1\n").expect("parse");
        let error = optional_child(anchored.root_node(), "file.yaml", "<root>", "x")
            .expect_err("anchored mapping rejected");
        assert!(error.actual.contains("anchored node &root"), "{error}");

        let plain = YamlDocument::parse("x: 1\n").expect("parse");
        assert!(optional_child(plain.root_node(), "file.yaml", "<root>", "x").is_ok());
        assert!(
            optional_child(plain.root_node(), "file.yaml", "<root>", "missing")
                .expect("missing optional child")
                .is_none()
        );
    }
}
