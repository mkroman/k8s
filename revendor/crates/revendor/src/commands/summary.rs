//! Human-readable change set summaries.

use revendor_core::changeset::{ChangeSet, FileChange};

/// Prints the versions and file operations in a change set.
pub(super) fn print_summary(plan: &ChangeSet) {
    let previous = plan.previous_version.as_deref().unwrap_or("none");
    println!(
        "{}: {previous} -> {} ({})",
        plan.component, plan.version, plan.commit_title
    );
    for change in &plan.files {
        println!("  {} {}", change_kind(change), change.path());
    }
    if !plan.summary.crds_removed.is_empty() {
        println!("  CRDs removed: {}", plan.summary.crds_removed.join(", "));
    }
}

const fn change_kind(change: &FileChange) -> &'static str {
    match change {
        FileChange::Write { .. } => "write",
        FileChange::Delete { .. } => "delete",
    }
}
