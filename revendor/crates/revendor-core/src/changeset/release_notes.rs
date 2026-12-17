//! Release-note body sanitization, issue-reference linking and git-hash links.
//!
//! The root re-exports the public preparation API; each leaf owns one concern:
//!
//! - `prepared` owns the pipeline that removes raw HTML, replaces eligible
//!   issue references and git hashes with placeholders, renders `CommonMark`
//!   and finalizes verified issue links and shortened git-hash links.
//! - `issues` scans inline text for eligible `#123` references.
//! - `hashes` scans inline text for eligible full SHA-1 git hashes.
//! - `tests` covers rendering, sanitization, issue scanning and hash scanning.

mod hashes;
mod issues;
mod prepared;
#[cfg(test)]
mod tests;

pub(super) use prepared::render_body;
pub use prepared::{PreparedReleaseNote, prepare_release_note_body};
