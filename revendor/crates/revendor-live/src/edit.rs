//! Immutable source snapshots and span-based edits.

use thiserror::Error;

/// A half-open byte range in UTF-8 source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// Inclusive byte offset.
    pub start: usize,
    /// Exclusive byte offset.
    pub end: usize,
}

impl Span {
    /// Creates a span without validating it against a source string.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Returns the length in bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Returns whether the span is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// A replacement of one byte span in a source document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanEdit {
    /// Span to replace.
    pub span: Span,
    /// Replacement text.
    pub replacement: String,
}

impl SpanEdit {
    /// Creates a span replacement.
    #[must_use]
    pub fn new(span: Span, replacement: impl Into<String>) -> Self {
        Self {
            span,
            replacement: replacement.into(),
        }
    }
}

/// Errors raised while composing or applying edits.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum EditError {
    /// A span was inverted, out of bounds, or not on UTF-8 boundaries.
    #[error("span {start}..{end} is invalid for a {length}-byte source: {reason}")]
    InvalidSpan {
        /// Start offset.
        start: usize,
        /// End offset.
        end: usize,
        /// Source length in bytes.
        length: usize,
        /// Why the span is invalid.
        reason: &'static str,
    },
    /// Two edits overlap or have an ambiguous insertion point.
    #[error("edit spans conflict: {first:?} and {second:?}")]
    Overlap {
        /// First conflicting edit.
        first: Span,
        /// Second conflicting edit.
        second: Span,
    },
    /// The edited text did not match the exact intended span replacements.
    #[error("edited text does not match intended span replacements: {message}")]
    Verification {
        /// Description of the mismatch.
        message: String,
    },
}

/// A set of non-overlapping edits over one immutable source snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSet {
    source: String,
    edits: Vec<SpanEdit>,
}

impl EditSet {
    /// Creates an edit set, kept as a compatibility alias for [`Self::try_new`].
    ///
    /// # Errors
    ///
    /// Returns [`EditError::InvalidSpan`] or [`EditError::Overlap`] for invalid
    /// span edits.
    #[deprecated(note = "use EditSet::try_new instead")]
    pub fn new(
        source: impl Into<std::sync::Arc<str>>,
        edits: impl IntoIterator<Item = SpanEdit>,
    ) -> Result<Self, EditError> {
        let source: std::sync::Arc<str> = source.into();
        Self::try_new(source.as_ref().to_owned(), edits)
    }

    /// Creates an edit set after rejecting out-of-bounds or overlapping spans.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::InvalidSpan`] for a span outside the source or
    /// inside a UTF-8 code point, and [`EditError::Overlap`] when two spans
    /// overlap or conflict at the same offset.
    pub fn try_new(
        source: impl Into<String>,
        edits: impl IntoIterator<Item = SpanEdit>,
    ) -> Result<Self, EditError> {
        let source: String = source.into();
        let mut edits: Vec<SpanEdit> = edits.into_iter().collect();
        for edit in &edits {
            validate_span(&source, edit.span)?;
        }
        edits.sort_by_key(|edit| (edit.span.start, edit.span.end));
        for pair in edits.windows(2) {
            let first = &pair[0];
            let second = &pair[1];
            let same_start = first.span.start == second.span.start;
            if second.span.start < first.span.end || same_start {
                return Err(EditError::Overlap {
                    first: first.span,
                    second: second.span,
                });
            }
        }
        Ok(Self { source, edits })
    }

    /// Returns the immutable source snapshot.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the sorted edits.
    #[must_use]
    pub fn edits(&self) -> &[SpanEdit] {
        &self.edits
    }

    /// Applies all edits and returns the new document.
    ///
    /// # Errors
    ///
    /// Spans were validated at construction, so this currently only fails if
    /// the invariant is somehow violated.
    pub fn apply(&self) -> Result<String, EditError> {
        let mut capacity = self.source.len();
        for edit in &self.edits {
            capacity = capacity
                .saturating_sub(edit.span.len())
                .saturating_add(edit.replacement.len());
        }
        let mut output = String::with_capacity(capacity);
        let mut cursor = 0;
        for edit in &self.edits {
            validate_span(&self.source, edit.span)?;
            output.push_str(&self.source[cursor..edit.span.start]);
            output.push_str(&edit.replacement);
            cursor = edit.span.end;
        }
        output.push_str(&self.source[cursor..]);
        Ok(output)
    }

    /// Applies all edits and verifies that only the intended spans changed.
    ///
    /// # Errors
    ///
    /// Returns an error if applying the edits fails or if the resulting bytes
    /// cannot be accounted for exactly by the recorded edits.
    pub fn apply_verified(&self) -> Result<String, EditError> {
        let edited = self.apply()?;
        self.verify_only_spans_changed(&edited)?;
        Ok(edited)
    }

    /// Verifies that `edited` differs from the source only inside the edits.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::Verification`] if untouched bytes were changed or
    /// a replacement is not present verbatim at its intended offset.
    pub fn verify_only_spans_changed(&self, edited: &str) -> Result<(), EditError> {
        let mut source_cursor = 0;
        let mut edited_cursor = 0;
        for edit in &self.edits {
            let unchanged = &self.source[source_cursor..edit.span.start];
            let remaining = edited
                .get(edited_cursor..)
                .ok_or_else(|| EditError::Verification {
                    message: "edited output is shorter than the source".to_owned(),
                })?;
            if !remaining.starts_with(unchanged) {
                return Err(EditError::Verification {
                    message: format!(
                        "bytes before span {}..{} changed unexpectedly",
                        edit.span.start, edit.span.end
                    ),
                });
            }
            edited_cursor += unchanged.len();
            let remaining = edited
                .get(edited_cursor..)
                .ok_or_else(|| EditError::Verification {
                    message: "edited output ended before a replacement".to_owned(),
                })?;
            if !remaining.starts_with(&edit.replacement) {
                return Err(EditError::Verification {
                    message: format!(
                        "replacement for span {}..{} is not present at its expected offset",
                        edit.span.start, edit.span.end
                    ),
                });
            }
            edited_cursor += edit.replacement.len();
            source_cursor = edit.span.end;
        }
        let tail = &self.source[source_cursor..];
        if edited.get(edited_cursor..) != Some(tail) {
            return Err(EditError::Verification {
                message: "bytes after the last edit changed unexpectedly".to_owned(),
            });
        }
        Ok(())
    }
}

const fn validate_span(source: &str, span: Span) -> Result<(), EditError> {
    if span.start > span.end {
        return Err(EditError::InvalidSpan {
            start: span.start,
            end: span.end,
            length: source.len(),
            reason: "start is after end",
        });
    }
    if span.end > source.len() {
        return Err(EditError::InvalidSpan {
            start: span.start,
            end: span.end,
            length: source.len(),
            reason: "end is out of bounds",
        });
    }
    if !source.is_char_boundary(span.start) || !source.is_char_boundary(span.end) {
        return Err(EditError::InvalidSpan {
            start: span.start,
            end: span.end,
            length: source.len(),
            reason: "not on UTF-8 character boundaries",
        });
    }
    Ok(())
}

/// A typed observed value together with its staged span edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome<T> {
    /// Typed values observed before and after the edit.
    pub observed: T,
    /// Non-overlapping edits over one immutable source snapshot.
    pub edits: EditSet,
}

impl<T> EditOutcome<T> {
    /// Applies and verifies the outcome's edits.
    ///
    /// # Errors
    ///
    /// Returns [`EditError`] if the edit set cannot be applied or verified.
    pub fn apply(&self) -> Result<String, EditError> {
        self.edits.apply_verified()
    }
}
