//! Fail-closed lossless YAML location and scalar editing.
//!
//! This module intentionally does not reserialize YAML. It uses the
//! [`yaml_edit`] lossless concrete-syntax tree as the parser and wraps it in a
//! small document abstraction with byte spans, scalar styles, and block-scalar
//! inner offset mapping. Callers replace exact scalar value spans while
//! preserving comments, quotes, block-scalar indentation, line endings, and
//! ordering. Unsupported or ambiguous YAML shapes fail closed.
//!
//! `yaml_edit` limitations handled here:
//! - duplicate keys are not rejected by parsing, so the standard validator is
//!   run and duplicate-key errors are treated as parse failures;
//! - anchors, aliases, and merge keys are indexed from the syntax tree so only
//!   ambiguous targets fail closed;
//! - `yaml_edit` exposes the decoded value of a block scalar but not a mapping
//!   from decoded offsets to source offsets, so a literal block scalar line map
//!   is built from its concrete range; explicit indentation indicators count
//!   from the enclosing mapping key or sequence dash column (including compact
//!   sequence mappings such as `- key: |2`); folded block scalars reject
//!   inner-span mapping;
//! - `yaml_edit::Document` rejects multiple documents and stream-level trivia
//!   such as comments before a leading `---` or comment-only files; single
//!   documents without stream-level trivia are accepted and round-trip
//!   losslessly. A completely empty stream parses as an explicit null node,
//!   which adapters reject as the wrong shape.
//!
//! The root re-exports the public document API. The document implementation
//! lives in `document`, concrete node types and paths in `model`, errors in
//! `error`, and `yaml_edit` conversion in `parse`.

mod document;
mod error;
mod model;
mod parse;

pub use document::{YamlDocument, verify_scalar};
pub use error::YamlError;
pub use model::{
    BlockScalarNode, BlockScalarStyle, Chomping, MappingNode, ResolvedNode, ScalarEntry,
    ScalarNode, ScalarStyle, SequenceNode, YamlPath,
};
pub(crate) use model::{Mapping, Node, NodeKind, Sequence};
