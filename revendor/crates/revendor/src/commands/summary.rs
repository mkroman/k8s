//! Human-readable change set summaries.

use revendor_core::changeset::{ChangeSet, FileChange, UnitKind};

/// Prints the versions and file operations in a change set.
pub(super) fn print_summary(plan: &ChangeSet) {
    if plan.unit.kind == UnitKind::Component
        && let Some(update) = plan.updates.first()
    {
        let previous = update.previous_version.as_deref().unwrap_or("none");
        println!(
            "{}: {previous} -> {} ({})",
            update.component, update.version, plan.commit_title
        );
    } else {
        println!("{}: {}", plan.unit.name, plan.commit_title);
        for update in &plan.updates {
            let previous = update.previous_version.as_deref().unwrap_or("none");
            println!("  {}: {previous} -> {}", update.component, update.version);
        }
    }
    for change in &plan.files {
        println!("  {} {}", change_kind(change), change.path());
    }
    for update in &plan.updates {
        if !update.summary.crds_removed.is_empty() {
            println!(
                "  CRDs removed from {}: {}",
                update.component,
                update.summary.crds_removed.join(", ")
            );
        }
    }
}

const fn change_kind(change: &FileChange) -> &'static str {
    match change {
        FileChange::Write { .. } => "write",
        FileChange::Delete { .. } => "delete",
    }
}
