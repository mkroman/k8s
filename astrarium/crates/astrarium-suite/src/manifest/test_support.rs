//! Shared fixtures for the manifest unit tests.

/// A valid native manifest with one project, one namespace and one app.
///
/// `extra_apps` is appended to the `[[apps]]` table and can add more apps.
#[must_use]
pub(super) fn base_manifest(extra_apps: &str) -> String {
    format!(
        r#"
[project]
name = "test"
root = "."

[[projects]]
name = "alpha"
source_repositories = ["*"]
destinations = [{{ namespace = "alpha" }}]

[[projects]]
name = "beta"
source_repositories = ["*"]
destinations = [{{ namespace = "alpha" }}]

[[projects]]
name = "gamma"
source_repositories = ["*"]
destinations = [{{ namespace = "alpha" }}]

[[namespaces]]
name = "alpha"

[[apps]]
name = "alpha"
namespace = "alpha"
source = "alpha"
{extra_apps}
"#
    )
}
