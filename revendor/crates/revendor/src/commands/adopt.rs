//! The `adopt` command.

use miette::IntoDiagnostic as _;
use revendor_core::changeset;
use revendor_core::digest::sha256_hex;
use revendor_core::lock::{LOCK_FORMAT, Lock};
use revendor_core::path::read_bytes;

use super::plan::{build_changeset, explicit_target, fetch_cached, release_notes};
use super::summary::print_summary;
use crate::context::Context;

/// Records the current vendored file in a lock without changing it.
pub(super) async fn run(context: &Context, name: &str, text: &str) -> miette::Result<i32> {
    let component = context.component(name)?;
    let (version, tag) = explicit_target(component, text)?;
    let fetched = fetch_cached(context, component, &version, &tag).await?;
    let file = component.file_for(text);
    let bytes = read_bytes(&context.root, &file).into_diagnostic()?;
    let digest = format!("sha256:{}", sha256_hex(&bytes));
    if digest != fetched.digest {
        return Err(miette::miette!(
            "{file} does not match upstream {tag}: hashes to {digest}, upstream is {}",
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
    let collected = release_notes(context, component, None, &version).await;
    let base = context.base()?;
    let plan = build_changeset(
        context,
        component,
        Some(&previous),
        &fetched,
        &collected,
        &base,
        false,
    )?;
    changeset::apply(&context.root, &plan).into_diagnostic()?;
    print_summary(&plan);
    Ok(0)
}
