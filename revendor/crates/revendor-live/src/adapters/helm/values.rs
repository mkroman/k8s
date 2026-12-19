//! Helm values image and version adapters.

use crate::adapters::staging;
use crate::adapters::yaml;
use crate::edit::EditOutcome;
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};
use crate::version::VersionFormat;
use crate::yaml::YamlPath;

use super::chart;

/// A request to update a complete OCI reference stored in a Helm values
/// scalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmValuesImageRequest {
    /// Repository-relative values file path used in diagnostics.
    pub file: String,
    /// YAML mapping path to the scalar holding the complete reference.
    pub path: YamlPath,
    /// Desired tag/digest pin policy.
    pub update: ImageUpdate,
}

/// Typed values observed by [`helm_values_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmValuesImageObserved {
    /// YAML path of the edited scalar.
    pub locator: String,
    /// Reference before the edit.
    pub before: OciReference,
    /// Reference after the edit.
    pub after: OciReference,
}

/// Updates a complete OCI image reference scalar in a Helm values file.
///
/// Repository and registry spelling is preserved, as are quoting style and
/// trailing comments. A tag-only update refuses to drop an embedded digest
/// unless `allow_remove_digest` is set; a digest-only update similarly refuses
/// to drop a tag unless `allow_remove_tag` is set.
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic for missing/ambiguous/unsupported YAML
/// shapes, template expressions, codec errors, or shape violations.
pub fn helm_values_image(
    source: &str,
    request: &HelmValuesImageRequest,
) -> Result<EditOutcome<HelmValuesImageObserved>, LiveError> {
    let file = &request.file;
    let locator = request.path.to_string();
    let document = yaml::parse_yaml(file, &locator, source)?;
    let scalar = document.scalar_at(&request.path).map_err(|error| {
        yaml::yaml_diagnostic(file, &locator, "single plain or quoted scalar", error)
    })?;
    let before = OciReference::parse(&scalar.value).map_err(|error| {
        LiveError::new(
            file,
            &locator,
            "complete OCI image reference",
            error.to_string(),
        )
    })?;
    let after = staging::updated_image(file, &locator, &before, &request.update)?;
    let replacement = after.render_full();
    let mut edits = Vec::new();
    if let Some(edit) = yaml::scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let edit_set = staging::stage_edits(file, &locator, source, edits)?;
    let edited = staging::apply_verified(file, &locator, &edit_set)?;
    chart::verify_yaml_scalar(file, &locator, &edited, &request.path, &replacement)?;
    Ok(EditOutcome {
        observed: HelmValuesImageObserved {
            locator,
            before,
            after,
        },
        edits: edit_set,
    })
}

/// A request to update a bare version scalar at a Helm values YAML path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmValuesVersionRequest {
    /// Repository-relative values file path used in diagnostics.
    pub file: String,
    /// YAML mapping path to the version scalar.
    pub path: YamlPath,
    /// Optional literal version format; when absent, the scalar is treated as
    /// a bare `{version}` token.
    pub format: Option<VersionFormat>,
    /// Version token to write.
    pub new_version: String,
}

/// Typed values observed by [`helm_values_version`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmValuesVersionObserved {
    /// YAML path of the edited scalar.
    pub locator: String,
    /// Scalar text before the edit.
    pub before: String,
    /// Scalar text after the edit.
    pub after: String,
}

/// Updates a bare version scalar at a YAML path in a Helm values file.
///
/// This adapter only validates and edits the version scalar shape; callers
/// resolve required images and proofs separately. Quoting and comments are
/// preserved.
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic for missing/ambiguous/unsupported YAML
/// shapes, template expressions, format mismatches, or invalid version
/// tokens.
pub fn helm_values_version(
    source: &str,
    request: &HelmValuesVersionRequest,
) -> Result<EditOutcome<HelmValuesVersionObserved>, LiveError> {
    let file = &request.file;
    let locator = request.path.to_string();
    let document = yaml::parse_yaml(file, &locator, source)?;
    let scalar = document.scalar_at(&request.path).map_err(|error| {
        yaml::yaml_diagnostic(
            file,
            &locator,
            "single plain or quoted version scalar",
            error,
        )
    })?;
    let bare = VersionFormat::try_new("{version}").map_err(|error| {
        LiveError::new(
            file,
            &locator,
            "valid bare version format",
            error.to_string(),
        )
    })?;
    let format = request.format.as_ref().unwrap_or(&bare);
    format.parse_value(&scalar.value).map_err(|error| {
        LiveError::new(
            file,
            &locator,
            format!("value matching version format {format}"),
            error.to_string(),
        )
    })?;
    let replacement = format.render(&request.new_version).map_err(|error| {
        LiveError::new(
            file,
            &locator,
            format!("valid version token for format {format}"),
            error.to_string(),
        )
    })?;
    let mut edits = Vec::new();
    if let Some(edit) = yaml::scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let before = scalar.value;
    let edit_set = staging::stage_edits(file, &locator, source, edits)?;
    let edited = staging::apply_verified(file, &locator, &edit_set)?;
    chart::verify_yaml_scalar(file, &locator, &edited, &request.path, &replacement)?;
    Ok(EditOutcome {
        observed: HelmValuesVersionObserved {
            locator,
            before,
            after: replacement,
        },
        edits: edit_set,
    })
}

#[cfg(test)]
mod tests {
    use crate::digest::Digest;
    use crate::oci::{ImageTag, ImageUpdate};
    use crate::version::VersionFormat;
    use crate::yaml::YamlPath;

    use super::{HelmValuesImageRequest, HelmValuesVersionRequest};

    const DIGEST_OLD: &str =
        "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";
    const DIGEST_NEW: &str =
        "sha256:2222222222222222222222222222222222222222222222222222222222222222";

    fn tag(value: &str) -> ImageTag {
        ImageTag::parse(value).expect("tag")
    }

    fn digest(value: &str) -> Digest {
        Digest::parse(value).expect("digest")
    }

    #[test]
    fn values_image_updates_tag_and_digest_at_realistic_path() {
        let source = "\
# Shared defaults for the Astrarium e2e suite.
#
# The catalog adapter merges this file into every imported app, so Helm charts
# can read `global.e2e`. Charts use:
#   .Values.e2e.probeImage | default .Values.global.e2e.probeImage
# so an app-specific value in values-kind.yaml still wins.
global:
  e2e:
    # renovate: datasource=docker depName=mirror.gcr.io/library/busybox
    probeImage: mirror.gcr.io/library/busybox:1.37.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4
    timeoutSeconds: 180
";
        let expected = source.replace(
            &format!("busybox:1.37.0@{DIGEST_OLD}"),
            &format!("busybox:1.38.0@{DIGEST_NEW}"),
        );
        let request = HelmValuesImageRequest {
            file: "hack/e2e/values-common.yaml".to_owned(),
            path: YamlPath::new(["global", "e2e", "probeImage"]),
            update: ImageUpdate::tag_and_digest(tag("1.38.0"), digest(DIGEST_NEW)),
        };
        let outcome = super::helm_values_image(source, &request).expect("values image");
        assert_eq!(outcome.observed.locator, "global.e2e.probeImage");
        assert_eq!(
            outcome.observed.before.render_full(),
            format!("mirror.gcr.io/library/busybox:1.37.0@{DIGEST_OLD}")
        );
        assert_eq!(
            outcome.observed.after.render_full(),
            format!("mirror.gcr.io/library/busybox:1.38.0@{DIGEST_NEW}")
        );
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn values_image_preserves_quotes_comments_and_registry_spelling() {
        let source = "image:\n  full: \"docker.io/busybox:1.37.0\" # keep quote\n";
        let expected = "image:\n  full: \"docker.io/busybox:1.38.0\" # keep quote\n";
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image", "full"]),
            update: ImageUpdate::tag_only(tag("1.38.0")),
        };
        let outcome = super::helm_values_image(source, &request).expect("tag only");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let digest_only_source = format!("image: docker.io/busybox@{DIGEST_OLD}\n");
        let expected = format!("image: docker.io/busybox@{DIGEST_NEW}\n");
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image"]),
            update: ImageUpdate::digest_only(digest(DIGEST_NEW)),
        };
        let outcome = super::helm_values_image(&digest_only_source, &request).expect("digest only");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn values_image_fails_closed_for_shape_and_quotes() {
        let source = format!("image: ghcr.io/org/app:1.0.0@{DIGEST_OLD}\n");
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image"]),
            update: ImageUpdate::tag_only(tag("1.1.0")),
        };
        let error = super::helm_values_image(&source, &request).expect_err("digest removal denied");
        assert!(
            error
                .actual
                .contains("tag-only update would remove embedded digest")
        );

        let allowed = HelmValuesImageRequest {
            update: ImageUpdate::TagOnly {
                tag: tag("1.1.0"),
                allow_remove_digest: true,
            },
            ..request.clone()
        };
        let outcome = super::helm_values_image(&source, &allowed).expect("digest removal allowed");
        assert_eq!(
            outcome.apply().expect("apply"),
            "image: ghcr.io/org/app:1.1.0\n"
        );

        let tagged = "image: ghcr.io/org/app:1.0.0\n";
        let digest_only = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image"]),
            update: ImageUpdate::digest_only(digest(DIGEST_NEW)),
        };
        let error = super::helm_values_image(tagged, &digest_only).expect_err("tag removal denied");
        assert!(error.actual.contains("digest-only update would remove tag"));

        let expression = "image: ghcr.io/org/app:${{ github.sha }}\n";
        let error =
            super::helm_values_image(expression, &request).expect_err("expression rejected");
        assert!(error.expected.contains("scalar") || error.actual.contains("expression"));

        let block = "image: |\n  ghcr.io/org/app:1.0.0\n";
        let error = super::helm_values_image(block, &request).expect_err("block scalar rejected");
        assert!(error.actual.contains("block scalar"));

        let mapping = "image:\n  repository: ghcr.io/org/app\n";
        let error = super::helm_values_image(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let missing = "image: ghcr.io/org/app:1.0.0 # keep\n";
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image.kubernetes.io/name"]),
            update: ImageUpdate::tag_only(tag("1.1.0")),
        };
        let error = super::helm_values_image(missing, &request).expect_err("missing path rejected");
        assert!(error.locator.contains("image.kubernetes.io/name"));
        assert!(error.actual.contains("missing key"));
    }

    #[test]
    fn values_version_updates_bare_and_formatted_scalar_preserving_comments() {
        let source = "\
connect:
  connect:
    # -- Connect version used for both connect-api and connect-sync.
    # renovate: datasource=docker depName=1password/connect-api
    version: \"1.8.5\"

  operator:
    # -- Operator version.
    # renovate: datasource=docker depName=1password/onepassword-operator
    version: \"1.12.1\"
";
        let expected = source.replace("\"1.8.5\"", "\"1.8.6\"");
        let request = HelmValuesVersionRequest {
            file: "onepassword-connect/values.yaml".to_owned(),
            path: YamlPath::new(["connect", "connect", "version"]),
            format: None,
            new_version: "1.8.6".to_owned(),
        };
        let outcome = super::helm_values_version(source, &request).expect("bare version");
        assert_eq!(outcome.observed.before, "1.8.5");
        assert_eq!(outcome.observed.after, "1.8.6");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let formatted = "component:\n  app.kubernetes.io/version: 'v1.2.3' # pinned\n";
        let expected = formatted.replace("'v1.2.3'", "'v1.2.4'");
        let request = HelmValuesVersionRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["component", "app.kubernetes.io/version"]),
            format: Some(VersionFormat::try_new("v{version}").expect("format")),
            new_version: "1.2.4".to_owned(),
        };
        let outcome = super::helm_values_version(formatted, &request).expect("formatted version");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let crlf = "app:\r\n  version: 1.0.0 # keep\r\n";
        let expected = "app:\r\n  version: 1.0.1 # keep\r\n";
        let request = HelmValuesVersionRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["app", "version"]),
            format: None,
            new_version: "1.0.1".to_owned(),
        };
        let outcome = super::helm_values_version(crlf, &request).expect("crlf version");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn values_version_rejects_bad_shapes_and_tokens() {
        let request = HelmValuesVersionRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["app", "version"]),
            format: None,
            new_version: "1.0.1".to_owned(),
        };
        let missing = "app:\n  other: 1.0.0\n";
        let error = super::helm_values_version(missing, &request).expect_err("missing path");
        assert_eq!(error.locator, "app.version");
        assert!(error.actual.contains("missing key"));

        let expression = "app:\n  version: ${{ github.ref }}\n";
        let error =
            super::helm_values_version(expression, &request).expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let non_bare = "app:\n  version: \"1.0.0 extra\"\n";
        assert!(super::helm_values_version(non_bare, &request).is_err());

        let invalid_new = HelmValuesVersionRequest {
            new_version: "../bad".to_owned(),
            ..request.clone()
        };
        assert!(super::helm_values_version("app:\n  version: 1.0.0\n", &invalid_new).is_err());

        let mapping = "app:\n  version:\n    major: 1\n";
        let error = super::helm_values_version(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let folded = "app:\n  version: >-\n    1.0.0\n";
        let error = super::helm_values_version(folded, &request).expect_err("folded rejected");
        assert!(error.actual.contains("block scalar"));
    }
}
