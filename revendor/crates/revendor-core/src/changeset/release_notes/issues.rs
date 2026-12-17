//! Scanning text for inline `#123` issue references.
//!
//! A reference is only eligible when the character before `#` does not look
//! like part of an identifier or URL, the digits do not start with zero, and
//! the character after the digits does not continue a word.

/// A single eligible `#123` reference and its byte range in the source text.
pub(super) struct IssueReference {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) number: u64,
}

/// Lazy scanner over eligible issue references in a text fragment.
pub(super) struct IssueReferences<'text> {
    text: &'text str,
    index: usize,
}

impl Iterator for IssueReferences<'_> {
    type Item = IssueReference;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.text.as_bytes();
        while self.index < bytes.len() {
            if bytes[self.index] != b'#' {
                self.index += 1;
                continue;
            }
            let start = self.index;
            self.index += 1;
            if !prefix_allows_issue_reference(self.text[..start].chars().next_back()) {
                continue;
            }
            let digits_start = start + 1;
            let mut end = digits_start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let valid_format = end > digits_start
                && bytes[digits_start] != b'0'
                && suffix_allows_issue_reference(self.text[end..].chars().next());
            if !valid_format {
                self.index = end.max(digits_start);
                continue;
            }
            let Ok(number) = self.text[digits_start..end].parse::<u64>() else {
                self.index = end;
                continue;
            };
            self.index = end;
            return Some(IssueReference { start, end, number });
        }
        None
    }
}

/// Creates a lazy iterator over eligible issue references in `text`.
pub(super) const fn issue_references(text: &str) -> IssueReferences<'_> {
    IssueReferences { text, index: 0 }
}

fn prefix_allows_issue_reference(character: Option<char>) -> bool {
    character.is_none_or(|character| {
        !(character.is_alphanumeric() || matches!(character, '_' | '/' | '#' | '&'))
    })
}

fn suffix_allows_issue_reference(character: Option<char>) -> bool {
    character.is_none_or(|character| !(character.is_alphanumeric() || character == '_'))
}
