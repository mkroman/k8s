//! The offline `check` command.

use miette::Result;
use revendor_core::check;

use crate::context::Context;

/// Checks the catalog, locks, files, references and owned globs offline.
pub(super) fn run(context: &Context) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let issues = check::check(&context.root, &context.catalog).into_diagnostic()?;
    for issue in &issues {
        match &issue.component {
            Some(component) => eprintln!("::error component={component}::{}", issue.message),
            None => eprintln!("::error::{}", issue.message),
        }
    }
    if issues.is_empty() {
        println!(
            "{} component(s) checked, no issues",
            context.catalog.components.len()
        );
        Ok(0)
    } else {
        println!("{} issue(s) found", issues.len());
        Ok(1)
    }
}
