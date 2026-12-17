//! Helm chart and values adapters.

mod artifacthub;

pub use artifacthub::{
    HelmArtifactHubImageEntry, HelmArtifactHubImageObserved, HelmArtifactHubImageRequest,
    HelmArtifactHubImagesObserved, HelmArtifactHubImagesRequest, helm_artifacthub_image,
    helm_artifacthub_images,
};

use crate::edit::EditOutcome;
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};
use crate::version::VersionFormat;
use crate::yaml::{YamlDocument, YamlPath};

use super::{apply_verified, parse_yaml, scalar_edit, stage_edits, updated_image, yaml_diagnostic};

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
    let document = parse_yaml(file, &locator, source)?;
    let scalar = document
        .scalar_at(&request.path)
        .map_err(|error| yaml_diagnostic(file, &locator, "single plain or quoted scalar", error))?;
    let before = OciReference::parse(&scalar.value).map_err(|error| {
        LiveError::new(
            file,
            &locator,
            "complete OCI image reference",
            error.to_string(),
        )
    })?;
    let after = updated_image(file, &locator, &before, &request.update)?;
    let replacement = after.render_full();
    let mut edits = Vec::new();
    if let Some(edit) = scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let edit_set = stage_edits(file, &locator, source, edits)?;
    let edited = apply_verified(file, &locator, &edit_set)?;
    verify_yaml_scalar(file, &locator, &edited, &request.path, &replacement)?;
    Ok(EditOutcome {
        observed: HelmValuesImageObserved {
            locator,
            before,
            after,
        },
        edits: edit_set,
    })
}

/// A request to update `Chart.yaml`'s root `appVersion` scalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmChartAppVersionRequest {
    /// Repository-relative `Chart.yaml` path used in diagnostics.
    pub file: String,
    /// Literal prefix/suffix representation such as `v{version}`.
    pub format: VersionFormat,
    /// Version token to render into the format.
    pub new_version: String,
}

/// Typed values observed by [`helm_chart_app_version`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmChartAppVersionObserved {
    /// Fixed locator (`appVersion`).
    pub locator: String,
    /// Scalar text before the edit.
    pub before: String,
    /// Scalar text after the edit.
    pub after: String,
}

/// Updates the `appVersion` scalar in a Helm `Chart.yaml`.
///
/// Plain, single-quoted, and double-quoted styles are preserved, along with
/// comments and line endings.
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic when the scalar is missing, ambiguous,
/// quoted incompatibly, contains an expression, or does not match the
/// configured version format.
pub fn helm_chart_app_version(
    source: &str,
    request: &HelmChartAppVersionRequest,
) -> Result<EditOutcome<HelmChartAppVersionObserved>, LiveError> {
    let file = &request.file;
    let path = YamlPath::new(["appVersion"]);
    let locator = path.to_string();
    let document = parse_yaml(file, &locator, source)?;
    let scalar = document.scalar_at(&path).map_err(|error| {
        yaml_diagnostic(
            file,
            &locator,
            "single plain or quoted appVersion scalar",
            error,
        )
    })?;
    request.format.parse_value(&scalar.value).map_err(|error| {
        LiveError::new(
            file,
            &locator,
            format!("value matching version format {}", request.format),
            error.to_string(),
        )
    })?;
    let replacement = request
        .format
        .render(&request.new_version)
        .map_err(|error| {
            LiveError::new(
                file,
                &locator,
                format!("valid version token for format {}", request.format),
                error.to_string(),
            )
        })?;
    let before = scalar.value.clone();
    let mut edits = Vec::new();
    if let Some(edit) = scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let edit_set = stage_edits(file, &locator, source, edits)?;
    let edited = apply_verified(file, &locator, &edit_set)?;
    verify_yaml_scalar(file, &locator, &edited, &path, &replacement)?;
    Ok(EditOutcome {
        observed: HelmChartAppVersionObserved {
            locator,
            before,
            after: replacement,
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
    let document = parse_yaml(file, &locator, source)?;
    let scalar = document.scalar_at(&request.path).map_err(|error| {
        yaml_diagnostic(
            file,
            &locator,
            "single plain or quoted version scalar",
            error,
        )
    })?;
    let bare = VersionFormat::new("{version}").map_err(|error| {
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
    let before = scalar.value.clone();
    let mut edits = Vec::new();
    if let Some(edit) = scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let edit_set = stage_edits(file, &locator, source, edits)?;
    let edited = apply_verified(file, &locator, &edit_set)?;
    verify_yaml_scalar(file, &locator, &edited, &request.path, &replacement)?;
    Ok(EditOutcome {
        observed: HelmValuesVersionObserved {
            locator,
            before,
            after: replacement,
        },
        edits: edit_set,
    })
}

pub(super) fn verify_yaml_scalar(
    file: &str,
    locator: &str,
    edited: &str,
    path: &YamlPath,
    expected: &str,
) -> Result<(), LiveError> {
    let document = YamlDocument::parse(edited)
        .map_err(|error| yaml_diagnostic(file, locator, "post-edit valid YAML document", error))?;
    document
        .verify_scalar_value(path, expected)
        .map_err(|error| {
            yaml_diagnostic(
                file,
                locator,
                format!("post-edit scalar {expected:?}"),
                error,
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{
        HelmChartAppVersionRequest, HelmValuesImageRequest, HelmValuesVersionRequest,
        helm_chart_app_version, helm_values_image, helm_values_version,
    };
    use crate::digest::Digest;
    use crate::oci::{ImageTag, ImageUpdate};
    use crate::version::VersionFormat;
    use crate::yaml::YamlPath;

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
        let outcome = helm_values_image(source, &request).expect("values image");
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
        let outcome = helm_values_image(source, &request).expect("tag only");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let digest_only_source = format!("image: docker.io/busybox@{DIGEST_OLD}\n");
        let expected = format!("image: docker.io/busybox@{DIGEST_NEW}\n");
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image"]),
            update: ImageUpdate::digest_only(digest(DIGEST_NEW)),
        };
        let outcome = helm_values_image(&digest_only_source, &request).expect("digest only");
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
        let error = helm_values_image(&source, &request).expect_err("digest removal denied");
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
        let outcome = helm_values_image(&source, &allowed).expect("digest removal allowed");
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
        let error = helm_values_image(tagged, &digest_only).expect_err("tag removal denied");
        assert!(error.actual.contains("digest-only update would remove tag"));

        let expression = "image: ghcr.io/org/app:${{ github.sha }}\n";
        let error = helm_values_image(expression, &request).expect_err("expression rejected");
        assert!(error.expected.contains("scalar") || error.actual.contains("expression"));

        let block = "image: |\n  ghcr.io/org/app:1.0.0\n";
        let error = helm_values_image(block, &request).expect_err("block scalar rejected");
        assert!(error.actual.contains("block scalar"));

        let mapping = "image:\n  repository: ghcr.io/org/app\n";
        let error = helm_values_image(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let missing = "image: ghcr.io/org/app:1.0.0 # keep\n";
        let request = HelmValuesImageRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["image.kubernetes.io/name"]),
            update: ImageUpdate::tag_only(tag("1.1.0")),
        };
        let error = helm_values_image(missing, &request).expect_err("missing path rejected");
        assert!(error.locator.contains("image.kubernetes.io/name"));
        assert!(error.actual.contains("missing key"));
    }

    #[test]
    fn chart_app_version_preserves_double_single_and_plain_styles() {
        let double = "\
apiVersion: v2
name: immich
# renovate: datasource=github-releases depName=immich-app/immich
appVersion: \"v3.4.3\"
kubeVersion: \">=1.25.0-0\"
";
        let expected = double.replace("\"v3.4.3\"", "\"v3.5.0\"");
        let request = HelmChartAppVersionRequest {
            file: "immich/Chart.yaml".to_owned(),
            format: VersionFormat::new("v{version}").expect("format"),
            new_version: "3.5.0".to_owned(),
        };
        let outcome = helm_chart_app_version(double, &request).expect("double appVersion");
        assert_eq!(outcome.observed.before, "v3.4.3");
        assert_eq!(outcome.observed.after, "v3.5.0");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let plain = "apiVersion: v2\nname: demo\nappVersion: 0.1.0 # keep\nversion: 0.1.0\n";
        let expected = plain.replace("appVersion: 0.1.0", "appVersion: 0.2.0");
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::new("{version}").expect("format"),
            new_version: "0.2.0".to_owned(),
        };
        let outcome = helm_chart_app_version(plain, &request).expect("plain appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let single = "apiVersion: v2\nname: demo\nappVersion: 'v1.2.3' # pinned\n";
        let expected = single.replace("'v1.2.3'", "'v1.2.4'");
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::new("v{version}").expect("format"),
            new_version: "1.2.4".to_owned(),
        };
        let outcome = helm_chart_app_version(single, &request).expect("single appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let crlf = "apiVersion: v2\r\nname: demo\r\nappVersion: \"v1.2.3\" # pinned\r\n";
        let expected = crlf.replace("\"v1.2.3\"", "\"v1.2.4\"");
        let outcome = helm_chart_app_version(crlf, &request).expect("crlf appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn chart_app_version_rejects_missing_mismatch_expression_and_bad_shape() {
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::new("v{version}").expect("format"),
            new_version: "1.2.4".to_owned(),
        };
        let missing = "apiVersion: v2\nname: demo\nversion: 0.1.0\n";
        let error = helm_chart_app_version(missing, &request).expect_err("missing appVersion");
        assert_eq!(error.locator, "appVersion");
        assert!(error.actual.contains("missing key"));

        assert!(
            helm_chart_app_version("# only a comment\n", &request)
                .expect_err("comment-only document rejected")
                .actual
                .contains("Invalid operation")
        );

        let mismatch = "appVersion: \"1.2.3\"\n";
        let error = helm_chart_app_version(mismatch, &request).expect_err("format mismatch");
        assert!(error.expected.contains("v{version}"));

        let expression = "appVersion: \"v${{ version }}\"\n";
        let error = helm_chart_app_version(expression, &request).expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let mapping = "appVersion:\n  value: v1.2.3\n";
        let error = helm_chart_app_version(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let bad_new = HelmChartAppVersionRequest {
            new_version: "1.2.3 extra".to_owned(),
            ..request
        };
        assert!(helm_chart_app_version("appVersion: \"v1.2.3\"\n", &bad_new).is_err());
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
        let outcome = helm_values_version(source, &request).expect("bare version");
        assert_eq!(outcome.observed.before, "1.8.5");
        assert_eq!(outcome.observed.after, "1.8.6");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let formatted = "component:\n  app.kubernetes.io/version: 'v1.2.3' # pinned\n";
        let expected = formatted.replace("'v1.2.3'", "'v1.2.4'");
        let request = HelmValuesVersionRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["component", "app.kubernetes.io/version"]),
            format: Some(VersionFormat::new("v{version}").expect("format")),
            new_version: "1.2.4".to_owned(),
        };
        let outcome = helm_values_version(formatted, &request).expect("formatted version");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let crlf = "app:\r\n  version: 1.0.0 # keep\r\n";
        let expected = "app:\r\n  version: 1.0.1 # keep\r\n";
        let request = HelmValuesVersionRequest {
            file: "app/values.yaml".to_owned(),
            path: YamlPath::new(["app", "version"]),
            format: None,
            new_version: "1.0.1".to_owned(),
        };
        let outcome = helm_values_version(crlf, &request).expect("crlf version");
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
        let error = helm_values_version(missing, &request).expect_err("missing path");
        assert_eq!(error.locator, "app.version");
        assert!(error.actual.contains("missing key"));

        let expression = "app:\n  version: ${{ github.ref }}\n";
        let error = helm_values_version(expression, &request).expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let non_bare = "app:\n  version: \"1.0.0 extra\"\n";
        assert!(helm_values_version(non_bare, &request).is_err());

        let invalid_new = HelmValuesVersionRequest {
            new_version: "../bad".to_owned(),
            ..request.clone()
        };
        assert!(helm_values_version("app:\n  version: 1.0.0\n", &invalid_new).is_err());

        let mapping = "app:\n  version:\n    major: 1\n";
        let error = helm_values_version(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let folded = "app:\n  version: >-\n    1.0.0\n";
        let error = helm_values_version(folded, &request).expect_err("folded rejected");
        assert!(error.actual.contains("block scalar"));
    }
}
