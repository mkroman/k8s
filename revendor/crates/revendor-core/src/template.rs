//! Catalog template rendering.

/// The current-version placeholder in a catalog template.
const CURRENT_VERSION_PLACEHOLDER: &str = "{current_version}";
/// The next-version placeholder in a catalog template.
const VERSION_PLACEHOLDER: &str = "{version}";

/// Renders a catalog template with `{current_version}` and `{version}`.
#[must_use]
pub fn render(template: &str, current_version: &str, version: &str) -> String {
    template
        .replace(CURRENT_VERSION_PLACEHOLDER, current_version)
        .replace(VERSION_PLACEHOLDER, version)
}
