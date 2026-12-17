//! Per-key advisory file locks for disk cache entries.

use std::fs::{File, OpenOptions};
use std::path::Path;

use super::store;
use crate::error::CacheStoreError;

/// Opens a per-key lock file, creating it when absent.
fn open_lock_file(path: &Path) -> Result<File, CacheStoreError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| store::io_error(path, source))
}

/// Takes a shared per-key lock, released when the returned file is dropped.
pub(super) fn lock_shared(path: &Path) -> Result<File, CacheStoreError> {
    let file = open_lock_file(path)?;
    file.lock_shared()
        .map_err(|source| store::io_error(path, source))?;
    Ok(file)
}

/// Takes an exclusive per-key lock, released when the returned file is dropped.
pub(super) fn lock_exclusive(path: &Path) -> Result<File, CacheStoreError> {
    let file = open_lock_file(path)?;
    file.lock()
        .map_err(|source| store::io_error(path, source))?;
    Ok(file)
}
