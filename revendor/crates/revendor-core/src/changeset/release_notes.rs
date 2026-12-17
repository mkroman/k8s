//! Release-note body sanitization and issue-reference linking.
//!
//! The root re-exports the public preparation API; each leaf owns one concern:
//!
//! - `prepared` owns the pipeline that removes raw HTML, replaces eligible
//!   issue references with placeholders, renders `CommonMark` and finalizes
//!   verified links.
//! - `issues` scans inline text for eligible `#123` references.
//! - `tests` covers rendering, sanitization and issue scanning.

mod issues;
mod prepared;
#[cfg(test)]
mod tests;

pub(super) use prepared::render_body;
pub use prepared::{PreparedReleaseNote, prepare_release_note_body};
