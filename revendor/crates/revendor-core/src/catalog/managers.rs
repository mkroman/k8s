//! Enabling and disabling live dependency managers.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::CatalogError;
use crate::path;

/// Maximum length of a dotted adapter or proof ID.
const MAX_DOTTED_ID_LEN: usize = 96;

/// Selection of the live dependency managers that may inspect the repository.
///
/// Adapter IDs are dotted canonical identifiers such as
/// `helm.chart.app-version`. Each dotted segment is a lowercase kebab label
/// matching `^[a-z0-9]+(?:-[a-z0-9]+)*$` with at least two segments and at most
/// 96 characters. The first dotted segment is the manager ID (for example
/// `helm`), and manager selection always matches that first segment.
///
/// An empty `enable` list enables every built-in manager. `enable` patterns are
/// matched against manager IDs with shell-style `*` and `?` globs confined to a
/// single kebab label; `/` and `.` are not allowed. `exclude_paths` patterns are
/// repository-relative path globs using `*`, `?`, and `**`; `**` matches across
/// `/` and `**/` matches zero or more leading path segments. Matching paths are
/// excluded from every manager.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Managers {
    /// Manager IDs or glob patterns to enable; empty enables every manager.
    pub enable: Vec<String>,
    /// Repository-relative path globs to exclude from all managers.
    pub exclude_paths: Vec<String>,
}

impl Managers {
    /// Returns whether `manager` is enabled by this selection.
    ///
    /// `manager` may be a manager ID or a full dotted adapter ID; only its
    /// leading dot-separated segment is matched against the `enable` patterns.
    #[must_use]
    pub fn is_enabled(&self, manager: &str) -> bool {
        let manager_id = manager.split_once('.').map_or(manager, |(id, _)| id);
        self.enable.is_empty()
            || self
                .enable
                .iter()
                .any(|pattern| path::glob_match(pattern, manager_id))
    }

    /// Returns whether repository-relative `path` is excluded from all
    /// managers.
    #[must_use]
    pub fn is_path_excluded(&self, path: &str) -> bool {
        self.exclude_paths
            .iter()
            .any(|pattern| path::glob_match(pattern, path))
    }

    pub(super) fn validate(&self) -> Result<(), CatalogError> {
        let mut enabled = BTreeSet::new();
        for pattern in &self.enable {
            if !valid_manager_pattern(pattern) {
                return Err(CatalogError::InvalidManager {
                    manager: pattern.clone(),
                });
            }
            if !enabled.insert(pattern.as_str()) {
                return Err(CatalogError::DuplicateManager {
                    manager: pattern.clone(),
                });
            }
        }
        let mut excluded = BTreeSet::new();
        for pattern in &self.exclude_paths {
            if !path::valid_path_pattern(pattern) {
                return Err(CatalogError::InvalidManager {
                    manager: pattern.clone(),
                });
            }
            if !excluded.insert(pattern.as_str()) {
                return Err(CatalogError::DuplicateManager {
                    manager: pattern.clone(),
                });
            }
        }
        Ok(())
    }
}

fn valid_manager_pattern(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.split('-').all(|label| {
            !label.is_empty()
                && label.chars().all(|character| {
                    character.is_ascii_lowercase()
                        || character.is_ascii_digit()
                        || matches!(character, '*' | '?')
                })
        })
        && path::try_compile_glob(pattern).is_ok()
}

/// Returns whether `value` is a lowercase kebab label.
pub(crate) fn valid_kebab_label(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        })
}

/// Returns whether `value` is a dotted lowercase kebab ID with at least two
/// segments and at most [`MAX_DOTTED_ID_LEN`] characters.
pub(crate) fn valid_dotted_id(value: &str) -> bool {
    value.len() <= MAX_DOTTED_ID_LEN
        && value.split_once('.').is_some_and(|(first, rest)| {
            valid_kebab_label(first) && rest.split('.').all(valid_kebab_label)
        })
}

#[cfg(test)]
mod tests {
    use super::Managers;
    use crate::catalog::CatalogError;
    use crate::path;

    #[test]
    fn empty_selection_enables_every_manager() {
        let managers = Managers::default();
        assert!(managers.is_enabled("helm-values"));
        assert!(managers.is_enabled("workflow-env"));
        assert!(managers.is_enabled("helm.chart.app-version"));
        assert!(managers.is_enabled("workflow.image-env.inline"));
        assert!(!managers.is_path_excluded("apps/demo/values.yaml"));
    }

    #[test]
    fn enable_supports_manager_globs_and_exclude_paths_supports_path_globs() {
        let managers = Managers {
            enable: vec!["helm-*".to_owned(), "kustomize".to_owned()],
            exclude_paths: vec!["renovate/**".to_owned(), "**/testdata/**".to_owned()],
        };
        assert!(managers.is_enabled("helm-values"));
        assert!(managers.is_enabled("helm-values.python.requirements"));
        assert!(managers.is_enabled("kustomize"));
        assert!(managers.is_enabled("kustomize.kustomization"));
        assert!(managers.is_enabled("helm-legacy"));
        assert!(!managers.is_enabled("workflow-env"));
        assert!(!managers.is_enabled("workflow.image-env.inline"));
        assert!(!managers.is_enabled("helm.chart.app-version"));

        assert!(managers.is_path_excluded("renovate/deps.toml"));
        assert!(managers.is_path_excluded("renovate/a/b.toml"));
        assert!(!managers.is_path_excluded("renovate"));
        assert!(managers.is_path_excluded("testdata/values.yaml"));
        assert!(managers.is_path_excluded("apps/testdata/values.yaml"));
        assert!(managers.is_path_excluded("apps/a/testdata/b/values.yaml"));
        assert!(!managers.is_path_excluded("apps/demo/values.yaml"));
        assert!(!managers.is_path_excluded("testdata2/values.yaml"));
    }

    #[test]
    fn path_globs_handle_globstar_and_single_segment_wildcards() {
        assert!(path::glob_match("**/foo", "foo"));
        assert!(path::glob_match("**/foo", "a/foo"));
        assert!(path::glob_match("**/foo", "a/b/foo"));
        assert!(!path::glob_match("**/foo", "a/foobar"));
        assert!(path::glob_match("foo/**", "foo/bar"));
        assert!(path::glob_match("foo/**", "foo/bar/baz"));
        assert!(!path::glob_match("foo/**", "foo"));
        assert!(path::glob_match("a/**/b", "a/b"));
        assert!(path::glob_match("a/**/b", "a/x/b"));
        assert!(path::glob_match("a/**/b", "a/x/y/b"));
        assert!(path::glob_match("**", "a/b/c"));
        assert!(path::glob_match(
            "apps/*/values.yaml",
            "apps/demo/values.yaml"
        ));
        assert!(!path::glob_match(
            "apps/*/values.yaml",
            "apps/nested/demo/values.yaml"
        ));
        assert!(path::glob_match("apps/?/values.yaml", "apps/a/values.yaml"));
        assert!(!path::glob_match(
            "apps/?/values.yaml",
            "apps/ab/values.yaml"
        ));
    }

    #[test]
    fn validates_patterns_and_rejects_duplicates_within_each_list() {
        let valid = Managers {
            enable: vec![
                "helm-*".to_owned(),
                "artifact-oci".to_owned(),
                "*-legacy".to_owned(),
                "helm-?".to_owned(),
                "*".to_owned(),
            ],
            exclude_paths: vec![
                "renovate/**".to_owned(),
                "**/testdata/**".to_owned(),
                "**/*.yaml".to_owned(),
                "apps/?/values.yaml".to_owned(),
            ],
        };
        assert!(
            valid.validate().is_ok(),
            "valid manager and exclusion patterns must validate"
        );

        for enable in [
            vec![String::new()],
            vec!["helm values".to_owned()],
            vec!["helm$values".to_owned()],
            vec!["helm.values".to_owned()],
            vec!["artifact/oci".to_owned()],
            vec!["Helm".to_owned()],
            vec!["helm_values".to_owned()],
            vec!["-helm".to_owned()],
            vec!["helm-".to_owned()],
            vec!["helm--values".to_owned()],
        ] {
            let invalid = Managers {
                enable,
                exclude_paths: Vec::new(),
            };
            assert!(matches!(
                invalid.validate(),
                Err(CatalogError::InvalidManager { .. })
            ));
        }

        for exclude_paths in [
            vec![String::new()],
            vec!["/absolute/**".to_owned()],
            vec!["trailing/".to_owned()],
            vec!["double//slash".to_owned()],
            vec!["../escape".to_owned()],
            vec!["app/test data/**".to_owned()],
            vec!["app/test\u{0007}/**".to_owned()],
            vec!["app/[ab]/**".to_owned()],
        ] {
            let invalid = Managers {
                enable: Vec::new(),
                exclude_paths,
            };
            assert!(matches!(
                invalid.validate(),
                Err(CatalogError::InvalidManager { .. })
            ));
        }

        let duplicate_enable = Managers {
            enable: vec!["helm-values".to_owned(), "helm-values".to_owned()],
            exclude_paths: Vec::new(),
        };
        assert!(matches!(
            duplicate_enable.validate(),
            Err(CatalogError::DuplicateManager { .. })
        ));

        let duplicate_exclude = Managers {
            enable: Vec::new(),
            exclude_paths: vec!["renovate/**".to_owned(), "renovate/**".to_owned()],
        };
        assert!(matches!(
            duplicate_exclude.validate(),
            Err(CatalogError::DuplicateManager { .. })
        ));

        let same_pattern_in_both_lists = Managers {
            enable: vec!["helm-values".to_owned()],
            exclude_paths: vec!["helm-values".to_owned()],
        };
        assert!(
            same_pattern_in_both_lists.validate().is_ok(),
            "the same pattern may appear once in each list"
        );
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(toml::from_str::<Managers>("enable = [\"helm-*\"]\nextra = true\n").is_err());
        assert!(
            toml::from_str::<Managers>("exclude = [\"renovate/**\"]\n").is_err(),
            "the old exclude field name must be rejected"
        );
        let managers: Managers =
            toml::from_str("exclude_paths = [\"renovate/**\"]\n").expect("exclude_paths parses");
        assert!(managers.is_path_excluded("renovate/deps.toml"));
    }
}
