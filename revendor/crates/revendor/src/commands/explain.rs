//! The `explain` command.

use miette::Result;
use revendor_core::DependencyLock;

use super::live;
use crate::context::Context;

/// Discovers live dependencies and explains one dependency and its lock.
pub(super) fn run(context: &Context, target: &str, json: bool) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let discovery = revendor_live::discover(&context.root, &context.catalog).into_diagnostic()?;
    let Some(dependency) = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == target)
    else {
        return Err(unknown_dependency_error(target, &discovery));
    };
    let lock = context.dependency_lock(&dependency.name)?;
    if json {
        let value = serde_json::json!({
            "dependency": dependency,
            "lock": lock.as_ref(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).into_diagnostic()?
        );
        return Ok(0);
    }
    let lock_path = DependencyLock::path_for(
        &context.catalog.settings.dependency_lock_dir,
        &dependency.name,
    );
    let rendered = live::render_explanation(
        dependency,
        &context.catalog.settings.dependencies,
        lock.as_ref(),
        &lock_path,
    );
    print!("{rendered}");
    Ok(0)
}

fn unknown_dependency_error(target: &str, discovery: &revendor_live::Discovery) -> miette::Report {
    if discovery.dependencies.is_empty() {
        return miette::miette!(
            "unknown dependency {target:?}; no live dependencies were discovered"
        );
    }
    let available = discovery
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    miette::miette!("unknown dependency {target:?}; available dependencies: {available}")
}
