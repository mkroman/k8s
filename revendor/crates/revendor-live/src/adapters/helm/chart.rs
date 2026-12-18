//! Helm `Chart.yaml` app-version adapter.

use crate::adapters::staging;
use crate::adapters::yaml;
use crate::edit::EditOutcome;
use crate::error::LiveError;
use crate::version::VersionFormat;
use crate::yaml::{YamlDocument, YamlPath};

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
    let document = yaml::parse_yaml(file, &locator, source)?;
    let scalar = document.scalar_at(&path).map_err(|error| {
        yaml::yaml_diagnostic(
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
    let mut edits = Vec::new();
    if let Some(edit) = yaml::scalar_edit(&document, file, &locator, &scalar, &replacement)? {
        edits.push(edit);
    }
    let before = scalar.value;
    let edit_set = staging::stage_edits(file, &locator, source, edits)?;
    let edited = staging::apply_verified(file, &locator, &edit_set)?;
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

pub(crate) fn verify_yaml_scalar(
    file: &str,
    locator: &str,
    edited: &str,
    path: &YamlPath,
    expected: &str,
) -> Result<(), LiveError> {
    let document = YamlDocument::parse(edited).map_err(|error| {
        yaml::yaml_diagnostic(file, locator, "post-edit valid YAML document", error)
    })?;
    document
        .verify_scalar_value(path, expected)
        .map_err(|error| {
            yaml::yaml_diagnostic(
                file,
                locator,
                format!("post-edit scalar {expected:?}"),
                error,
            )
        })
}

#[cfg(test)]
mod tests {
    use crate::version::VersionFormat;

    use super::HelmChartAppVersionRequest;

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
            format: VersionFormat::try_new("v{version}").expect("format"),
            new_version: "3.5.0".to_owned(),
        };
        let outcome = super::helm_chart_app_version(double, &request).expect("double appVersion");
        assert_eq!(outcome.observed.before, "v3.4.3");
        assert_eq!(outcome.observed.after, "v3.5.0");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let plain = "apiVersion: v2\nname: demo\nappVersion: 0.1.0 # keep\nversion: 0.1.0\n";
        let expected = plain.replace("appVersion: 0.1.0", "appVersion: 0.2.0");
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::try_new("{version}").expect("format"),
            new_version: "0.2.0".to_owned(),
        };
        let outcome = super::helm_chart_app_version(plain, &request).expect("plain appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let single = "apiVersion: v2\nname: demo\nappVersion: 'v1.2.3' # pinned\n";
        let expected = single.replace("'v1.2.3'", "'v1.2.4'");
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::try_new("v{version}").expect("format"),
            new_version: "1.2.4".to_owned(),
        };
        let outcome = super::helm_chart_app_version(single, &request).expect("single appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let crlf = "apiVersion: v2\r\nname: demo\r\nappVersion: \"v1.2.3\" # pinned\r\n";
        let expected = crlf.replace("\"v1.2.3\"", "\"v1.2.4\"");
        let outcome = super::helm_chart_app_version(crlf, &request).expect("crlf appVersion");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn chart_app_version_rejects_missing_mismatch_expression_and_bad_shape() {
        let request = HelmChartAppVersionRequest {
            file: "demo/Chart.yaml".to_owned(),
            format: VersionFormat::try_new("v{version}").expect("format"),
            new_version: "1.2.4".to_owned(),
        };
        let missing = "apiVersion: v2\nname: demo\nversion: 0.1.0\n";
        let error =
            super::helm_chart_app_version(missing, &request).expect_err("missing appVersion");
        assert_eq!(error.locator, "appVersion");
        assert!(error.actual.contains("missing key"));

        assert!(
            super::helm_chart_app_version("# only a comment\n", &request)
                .expect_err("comment-only document rejected")
                .actual
                .contains("Invalid operation")
        );

        let mismatch = "appVersion: \"1.2.3\"\n";
        let error = super::helm_chart_app_version(mismatch, &request).expect_err("format mismatch");
        assert!(error.expected.contains("v{version}"));

        let expression = "appVersion: \"v${{ version }}\"\n";
        let error =
            super::helm_chart_app_version(expression, &request).expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let mapping = "appVersion:\n  value: v1.2.3\n";
        let error = super::helm_chart_app_version(mapping, &request).expect_err("mapping rejected");
        assert!(error.actual.contains("mapping"));

        let bad_new = HelmChartAppVersionRequest {
            new_version: "1.2.3 extra".to_owned(),
            ..request
        };
        assert!(
            super::helm_chart_app_version("appVersion: \"v1.2.3\"\n", &bad_new).is_err(),
            "invalid replacement token must be rejected"
        );
    }
}
