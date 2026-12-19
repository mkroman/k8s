//! The `discover` command.

use miette::Result;

use super::live;
use crate::context::Context;

/// Discovers live dependency candidates and prints either JSON or a summary.
///
/// # Errors
///
/// Returns an error when discovery or JSON serialization fails.
pub(super) fn run(context: &Context, json: bool) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let discovery = revendor_live::discover(&context.root, &context.catalog).into_diagnostic()?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&discovery).into_diagnostic()?
        );
        return Ok(0);
    }
    let rendered = live::render_discovery(&discovery, &context.catalog.settings.dependencies);
    print!("{rendered}");
    Ok(0)
}
