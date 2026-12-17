//! Reading and writing change set documents at the CLI boundary.

use std::path::Path;

use miette::Result;
use revendor_core::changeset::ChangeSet;

/// Reads a change set from `path`, or from standard input when it is `-`.
pub(super) fn read_changeset(path: &str) -> Result<ChangeSet> {
    use miette::IntoDiagnostic as _;

    let text = if path == "-" {
        use std::io::{self, Read as _};

        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| miette::miette!("failed to read stdin: {error}"))?;
        text
    } else {
        std::fs::read_to_string(path)
            .map_err(|error| miette::miette!("failed to read {path}: {error}"))?
    };
    serde_json::from_str(&text).into_diagnostic()
}

/// Writes a change set as pretty JSON, replacing `path` atomically.
pub(super) fn write_json(path: &Path, plan: &ChangeSet) -> Result<()> {
    use miette::IntoDiagnostic as _;

    let text = serde_json::to_string_pretty(plan).into_diagnostic()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| miette::miette!("failed to create {}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)
        .map_err(|error| miette::miette!("failed to write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path)
        .map_err(|error| miette::miette!("failed to write {}: {error}", path.display()))?;
    Ok(())
}
