//! Catalog validation tasks.

use std::process::Command;

use miette::Result;
/// Runs a deduplicated list of validation tasks in order.
pub(super) fn validate_tasks(tasks: &[String]) -> Result<()> {
    for task in tasks {
        println!("running mise run {task}");
        let status = Command::new("mise")
            .args(["run", task])
            .status()
            .map_err(|error| miette::miette!("failed to run mise: {error}"))?;
        if !status.success() {
            return Err(miette::miette!("validation task {task} failed"));
        }
    }
    Ok(())
}
