//! The `adopt` command.

use miette::Result;
use revendor_core::changeset;
use revendor_core::digest;
use revendor_core::lock::{LOCK_FORMAT, Lock};
use revendor_core::path;

use super::plan;
use super::summary;
use crate::context::Context;

/// Records the current vendored file in a lock without changing it.
///
/// # Errors
///
/// Returns an error when target resolution, fetching, verification, change-set
/// staging or applying fails.
pub(super) async fn run(context: &Context, name: &str, text: &str) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let component = context.component(name)?;
    let target = plan::explicit_target(component, text)?;
    let fetched = plan::fetch_cached(context, component, &target.version, &target.tag).await?;
    let file = component.file_for(text);
    let bytes = path::read_bytes(&context.root, &file).into_diagnostic()?;
    let digest = format!("sha256:{}", digest::sha256_hex(&bytes));
    if digest != fetched.digest {
        return Err(miette::miette!(
            "{file} does not match upstream {}: hashes to {digest}, upstream is {}",
            target.tag,
            fetched.digest
        ));
    }
    let existing = context.lock(name)?;
    let previous = Lock {
        format: LOCK_FORMAT,
        tool_version: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        version: text.to_owned(),
        tag: fetched.tag.clone(),
        commit: fetched.commit.sha.clone(),
        verified: fetched.commit.verified,
        digest,
        digest_kind: fetched.digest_kind,
        source_ref: fetched.source_ref.clone(),
        file,
        size: bytes.len() as u64,
        hold: existing.is_some_and(|lock| lock.hold),
    };
    let collected = plan::release_notes(context, component, None, &target.version).await;
    let base = context.base()?;
    // Adopting an existing vendored file never needs the CRD-removal override.
    let plan = plan::build_changeset(
        context,
        component,
        Some(&previous),
        &fetched,
        &collected,
        &base,
        false,
    )?;
    changeset::apply(&context.root, &plan).into_diagnostic()?;
    summary::print_summary(&plan);
    Ok(0)
}
