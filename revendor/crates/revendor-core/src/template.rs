//! Catalog template rendering.

/// Renders a catalog template with `{current_version}` and `{version}`.
#[must_use]
pub fn render(template: &str, current_version: &str, version: &str) -> String {
    template
        .replace("{current_version}", current_version)
        .replace("{version}", version)
}
