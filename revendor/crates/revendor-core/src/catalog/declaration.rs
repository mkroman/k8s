//! Live dependency declarations and their local proofs.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{CatalogError, DependencyBump, DependencySource};
use crate::duration;
use crate::error::Result;
use crate::path;

/// How a live update is proven before it is proposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ProofConfig {
    /// Render a Helm chart locally and inspect the result.
    #[serde(rename = "helm.render")]
    HelmRender {
        /// Repository-relative path of the chart directory.
        chart: String,
        /// Optional release name passed to Helm.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
        /// Repository-relative value files passed to Helm.
        #[serde(default)]
        values: Vec<String>,
    },
}

impl ProofConfig {
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::HelmRender {
                chart,
                release,
                values,
            } => {
                validate_relative_path(chart)?;
                if let Some(release) = release
                    && !valid_release(release)
                {
                    return Err(CatalogError::InvalidProofRelease {
                        release: release.clone(),
                    }
                    .into());
                }
                for value in values {
                    validate_relative_path(value)?;
                }
            }
        }
        Ok(())
    }
}

/// One live dependency occurrence inside a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    /// Repository-relative file containing the dependency value.
    pub file: String,
    /// YAML mapping path to the value; segments are literal keys.
    pub path: Vec<String>,
    /// Where new versions are discovered.
    pub source: DependencySource,
    /// Image repositories rendered alongside this dependency.
    #[serde(default)]
    pub requires_images: Vec<String>,
    /// Optional local proof used to validate updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<ProofConfig>,
    /// Per-declaration override of the maximum allowed bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bump: Option<DependencyBump>,
    /// Per-declaration override of the minimum release age.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_age: Option<String>,
    /// Per-declaration override of the release readiness delay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_after: Option<String>,
    /// Explicit dependency ID; when omitted, the live layer derives one from
    /// the source repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<String>,
}

impl Declaration {
    /// Returns the explicitly configured dependency ID, when present.
    #[must_use]
    pub fn dependency_id(&self) -> Option<&str> {
        self.dependency.as_deref()
    }

    pub(super) fn validate(&self) -> Result<()> {
        if path::relative_path_problem(&self.file).is_some() {
            return Err(CatalogError::InvalidDeclarationFile {
                file: self.file.clone(),
            }
            .into());
        }
        if self.path.is_empty()
            || self
                .path
                .iter()
                .any(|segment| segment.is_empty() || segment.chars().any(char::is_control))
        {
            return Err(CatalogError::InvalidDeclarationPath {
                file: self.file.clone(),
            }
            .into());
        }
        self.source.validate()?;
        for image in &self.requires_images {
            if !valid_image_repository(image) {
                return Err(CatalogError::InvalidImageRepository {
                    image: image.clone(),
                }
                .into());
            }
        }
        if let Some(proof) = &self.proof {
            proof.validate()?;
        }
        if let Some(min_age) = &self.min_age {
            duration::parse_duration(min_age)?;
        }
        if let Some(ready_after) = &self.ready_after {
            duration::parse_duration(ready_after)?;
        }
        if let Some(dependency) = &self.dependency
            && !valid_dependency_name(dependency)
        {
            return Err(CatalogError::InvalidDeclarationDependency {
                name: dependency.clone(),
            }
            .into());
        }
        Ok(())
    }
}

/// Returns whether `name` is a valid component, group, or dependency name.
pub(crate) fn valid_dependency_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
}

fn validate_relative_path(value: &str) -> Result<()> {
    if value.trim().is_empty() || value.trim() != value || value.chars().any(char::is_control) {
        return Err(CatalogError::EmptyProofPath {
            path: value.to_owned(),
        }
        .into());
    }
    path::safe_join(Path::new("/"), value)?;
    Ok(())
}

/// Validates a Helm release name: lowercase ASCII letters, digits, and hyphens,
/// starting and ending with a letter or digit, at most 53 characters.
fn valid_release(release: &str) -> bool {
    let bytes = release.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 53
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
}

/// Validates an image repository locator such as `ghcr.io/owner/name` or
/// `registry.example.com:5000/owner/name`. Tags, digests, URL schemes, empty
/// path segments, and whitespace or control characters are rejected.
fn valid_image_repository(image: &str) -> bool {
    if image.is_empty()
        || image.trim() != image
        || image
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || image.contains("://")
        || image.contains('@')
    {
        return false;
    }
    let segments: Vec<&str> = image.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return false;
    }
    let numbered_segments = segments.iter().enumerate();
    for (index, segment) in numbered_segments {
        if *segment == "." || *segment == ".." {
            return false;
        }
        if index == 0 {
            let (host, port) = match segment.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (*segment, None),
            };
            if host.is_empty()
                || segment.matches(':').count() > 1
                || !host.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
                })
            {
                return false;
            }
            if let Some(port) = port
                && (port.is_empty() || !port.chars().all(|character| character.is_ascii_digit()))
            {
                return false;
            }
        } else if !segment.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        }) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{Declaration, ProofConfig};
    use crate::catalog::{CatalogError, DependencyBump};
    use crate::error::CoreError;

    const DECLARATION: &str = r#"
file = "apps/demo/values.yaml"
path = ["image", "tag"]
source = { kind = "github.release", repository = "owner/name", tag = "v{version}" }
"#;

    fn parse(text: &str) -> Declaration {
        toml::from_str(text).expect("declaration parses")
    }

    #[test]
    fn validates_a_minimal_declaration() {
        let declaration = parse(DECLARATION);
        assert_eq!(declaration.path, ["image", "tag"]);
        assert_eq!(declaration.dependency_id(), None);
        declaration.validate().expect("declaration validates");
    }

    #[test]
    fn accepts_policy_overrides_proof_and_images() {
        let text = format!(
            r#"{DECLARATION}
requires_images = ["ghcr.io/owner/name"]
proof = {{ kind = "helm.render", chart = "charts/demo", release = "demo", values = ["values.yaml"] }}
max_bump = "patch"
min_age = "1h"
ready_after = "5m"
dependency = "demo"
"#
        );
        let declaration = parse(&text);
        assert_eq!(declaration.dependency_id(), Some("demo"));
        assert_eq!(declaration.max_bump, Some(DependencyBump::Patch));
        declaration.validate().expect("declaration validates");
    }

    #[test]
    fn rejects_unsafe_or_empty_paths() {
        for file in [
            "",
            "../escape.yaml",
            "./apps/demo/values.yaml",
            "apps//demo/values.yaml",
            "apps/demo/",
            "apps/./demo/values.yaml",
            "apps/../demo/values.yaml",
            "/apps/demo/values.yaml",
        ] {
            let declaration = parse(&DECLARATION.replace("apps/demo/values.yaml", file));
            assert!(
                matches!(
                    declaration.validate(),
                    Err(CoreError::Catalog(
                        CatalogError::InvalidDeclarationFile { .. }
                    ))
                ),
                "declaration file {file:?} must be rejected"
            );
        }

        let mut backslash_file = parse(DECLARATION);
        backslash_file.file = "apps\\demo\\values.yaml".to_owned();
        assert!(matches!(
            backslash_file.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationFile { .. }
            ))
        ));

        let empty_path = parse(&DECLARATION.replace("path = [\"image\", \"tag\"]", "path = []"));
        assert!(matches!(
            empty_path.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationPath { .. }
            ))
        ));

        let empty_segment =
            parse(&DECLARATION.replace("path = [\"image\", \"tag\"]", "path = [\"image\", \"\"]"));
        assert!(matches!(
            empty_segment.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationPath { .. }
            ))
        ));
    }

    #[test]
    fn allows_literal_keys_with_dots_and_slashes() {
        let declaration = parse(&DECLARATION.replace(
            "path = [\"image\", \"tag\"]",
            "path = [\"annotations\", \"example.io/image\", \"tag\"]",
        ));
        declaration.validate().expect("literal keys validate");
    }

    #[test]
    fn rejects_invalid_fields_and_durations() {
        let empty_file = parse(&DECLARATION.replace("apps/demo/values.yaml", ""));
        assert!(matches!(
            empty_file.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationFile { .. }
            ))
        ));

        let bad_image = parse(&format!("{DECLARATION}\nrequires_images = [\"\"]\n"));
        assert!(matches!(
            bad_image.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidImageRepository { .. }
            ))
        ));

        let bad_duration = parse(&format!("{DECLARATION}\nmin_age = \"soon\"\n"));
        assert!(
            bad_duration.validate().is_err(),
            "an invalid duration must be rejected"
        );

        let bad_name = parse(&format!("{DECLARATION}\ndependency = \"Bad_Name\"\n"));
        assert!(matches!(
            bad_name.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationDependency { .. }
            ))
        ));
    }

    #[test]
    fn validates_helm_render_proofs() {
        let parsed: ProofConfig = toml::from_str(
            "kind = \"helm.render\"\nchart = \"charts/demo\"\nrelease = \"demo\"\nvalues = [\"values.yaml\"]\n",
        )
        .expect("helm.render proof parses");
        parsed.validate().expect("parsed proof validates");
        assert!(
            toml::from_str::<ProofConfig>("kind = \"helm-render\"\nchart = \"charts/demo\"\n")
                .is_err()
        );

        let valid = ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: Some("demo".to_owned()),
            values: vec!["values.yaml".to_owned()],
        };
        valid.validate().expect("proof validates");

        let unsafe_chart = ProofConfig::HelmRender {
            chart: "../charts/demo".to_owned(),
            release: None,
            values: Vec::new(),
        };
        assert!(
            unsafe_chart.validate().is_err(),
            "a chart path escaping the repository must be rejected"
        );

        let empty_values = ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: None,
            values: vec![String::new()],
        };
        assert!(matches!(
            empty_values.validate(),
            Err(CoreError::Catalog(CatalogError::EmptyProofPath { .. }))
        ));

        for release in [
            String::new(),
            "my release".to_owned(),
            " demo".to_owned(),
            "demo ".to_owned(),
            "Demo".to_owned(),
            "-demo".to_owned(),
            "demo-".to_owned(),
            "demo_1".to_owned(),
        ] {
            let invalid = ProofConfig::HelmRender {
                chart: "charts/demo".to_owned(),
                release: Some(release.clone()),
                values: Vec::new(),
            };
            assert!(
                matches!(
                    invalid.validate(),
                    Err(CoreError::Catalog(CatalogError::InvalidProofRelease { .. }))
                ),
                "release {release:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_control_characters_in_paths() {
        let mut bad_file = parse(DECLARATION);
        bad_file.file = "apps/demo/values\u{0007}.yaml".to_owned();
        assert!(matches!(
            bad_file.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationFile { .. }
            ))
        ));

        let mut bad_path = parse(DECLARATION);
        bad_path.path = vec!["image".to_owned(), "tag\u{0007}".to_owned()];
        assert!(matches!(
            bad_path.validate(),
            Err(CoreError::Catalog(
                CatalogError::InvalidDeclarationPath { .. }
            ))
        ));

        let bad_chart = ProofConfig::HelmRender {
            chart: "charts/de\u{0007}mo".to_owned(),
            release: None,
            values: Vec::new(),
        };
        assert!(matches!(
            bad_chart.validate(),
            Err(CoreError::Catalog(CatalogError::EmptyProofPath { .. }))
        ));

        let bad_values = ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: None,
            values: vec!["values\u{0007}.yaml".to_owned()],
        };
        assert!(matches!(
            bad_values.validate(),
            Err(CoreError::Catalog(CatalogError::EmptyProofPath { .. }))
        ));
    }

    #[test]
    fn validates_image_repositories() {
        for image in [
            "ghcr.io/owner/name",
            "registry.example.com:5000/owner/name",
            "owner/name",
        ] {
            let text = format!("{DECLARATION}\nrequires_images = [\"{image}\"]\n");
            parse(&text)
                .validate()
                .unwrap_or_else(|error| panic!("image {image:?} must validate: {error}"));
        }

        for image in [
            "",
            " ghcr.io/owner/name",
            "ghcr.io/owner/name ",
            "https://ghcr.io/owner/name",
            "ghcr.io/owner/name:latest",
            "ghcr.io/owner/name@sha256:deadbeef",
            "ghcr.io/owner/name/",
            "/owner/name",
            "ghcr.io//name",
            "ghcr.io",
            "ghcr.io/owner/na me",
            "ghcr.io/owner/name\n",
            "registry:notaport/owner/name",
            "registry:5000:6000/owner/name",
        ] {
            let text = format!(
                "{DECLARATION}\nrequires_images = [\"{}\"]\n",
                image.replace('\n', "\\n")
            );
            assert!(
                matches!(
                    parse(&text).validate(),
                    Err(CoreError::Catalog(
                        CatalogError::InvalidImageRepository { .. }
                    ))
                ),
                "image {image:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unknown_fields_on_declaration_types() {
        assert!(
            toml::from_str::<Declaration>(&format!("{DECLARATION}\nextra = true\n")).is_err(),
            "unknown declaration fields must be rejected"
        );
        assert!(
            toml::from_str::<ProofConfig>(
                "kind = \"helm.render\"\nchart = \"charts/demo\"\nextra = true\n"
            )
            .is_err()
        );
        assert!(
            toml::from_str::<ProofConfig>("kind = \"unknown\"\n").is_err(),
            "unknown proof kinds must be rejected"
        );
    }

    #[test]
    fn serializes_dotted_proof_kind() {
        let proof = ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: None,
            values: Vec::new(),
        };
        let text = toml::to_string(&proof).expect("serialises");
        assert!(text.contains("kind = \"helm.render\""), "{text}");
        let parsed: ProofConfig = toml::from_str(&text).expect("parses");
        assert_eq!(parsed, proof);
    }
}
