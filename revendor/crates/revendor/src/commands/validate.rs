//! Catalog validation tasks.

use revendor_core::catalog::Component;

/// Runs the component's `mise` validation tasks in order.
pub(super) fn validate(component: &Component) -> miette::Result<()> {
    for task in &component.validate {
        println!("running mise run {task}");
        let status = std::process::Command::new("mise")
            .args(["run", task])
            .status()
            .map_err(|error| miette::miette!("failed to run mise: {error}"))?;
        if !status.success() {
            return Err(miette::miette!("validation task {task} failed"));
        }
    }
    Ok(())
}
