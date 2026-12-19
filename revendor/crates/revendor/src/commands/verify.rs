//! The `verify` command.

use miette::Result;
use revendor_core::path;
use semver::Version;

use super::plan;
use crate::context::Context;

/// Re-downloads locked artifacts and proves the recorded digests.
///
/// # Errors
///
/// Returns an error when a locked version cannot be parsed or loading a lock
/// or source client fails.
pub(super) async fn run(context: &Context, only: Option<&str>) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let mut failures = 0;
    for component in &context.catalog.components {
        if only.is_some_and(|name| name != component.name) {
            continue;
        }
        let Some(lock) = context.lock(&component.name)? else {
            eprintln!("::warning::{} has no lock", component.name);
            continue;
        };
        let version: Version = lock
            .version
            .parse()
            .map_err(|error| miette::miette!("{}: {error}", component.name))?;
        let source = context.uncached_source(component).into_diagnostic()?;
        let fetched = plan::fetch(source.as_ref(), component, &version, &lock.tag).await?;
        let mut ok = fetched.commit.sha == lock.commit;
        if !ok {
            eprintln!(
                "::error component={}::tag {} resolves to {}, lock records {}",
                component.name, lock.tag, fetched.commit.sha, lock.commit
            );
        }
        if fetched.source_ref != lock.source_ref {
            eprintln!(
                "::error component={}::upstream source is {}, lock records {}",
                component.name, fetched.source_ref, lock.source_ref
            );
            ok = false;
        }
        match path::read_bytes(&context.root, &lock.file) {
            Ok(bytes) => {
                if !lock.file_issues(&bytes).is_empty() {
                    eprintln!(
                        "::error component={}::{} does not match the lock",
                        component.name, lock.file
                    );
                    ok = false;
                }
            }
            Err(error) => {
                eprintln!("::error component={}::{error}", component.name);
                ok = false;
            }
        }
        if fetched.digest != lock.digest {
            eprintln!(
                "::error component={}::{} hashes to {}, lock records {}",
                component.name, lock.file, fetched.digest, lock.digest
            );
            ok = false;
        }
        if lock.verified && !fetched.commit.verified {
            eprintln!(
                "::error component={}::commit {} was verified, now reports unverified",
                component.name, lock.commit
            );
            ok = false;
        }
        if ok {
            println!("{}: {} verified", component.name, lock.version);
        } else {
            failures += 1;
        }
    }
    Ok(i32::from(failures != 0))
}
