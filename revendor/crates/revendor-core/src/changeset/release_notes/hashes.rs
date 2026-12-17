//! Scanning text for full SHA-1 git hashes.
//!
//! A hash is only eligible when it is exactly 40 hexadecimal characters and is
//! not part of a longer identifier, path or URL. Shorter hashes are ignored
//! because they are ambiguous in prose.

/// Length of a full SHA-1 git hash.
pub(super) const FULL_HASH_LEN: usize = 40;

/// Length of the shortened hash displayed in links.
pub(super) const SHORT_HASH_LEN: usize = 7;

/// A single eligible git hash and its byte range in the source text.
pub(super) struct GitHash {
    pub(super) start: usize,
    pub(super) end: usize,
}

/// Lazy scanner over eligible full git hashes in a text fragment.
pub(super) struct GitHashes<'text> {
    text: &'text str,
    index: usize,
}

impl Iterator for GitHashes<'_> {
    type Item = GitHash;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.text.as_bytes();
        while self.index < bytes.len() {
            if !bytes[self.index].is_ascii_hexdigit() {
                self.index += 1;
                continue;
            }
            let start = self.index;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            self.index = end;
            if end - start != FULL_HASH_LEN {
                continue;
            }
            if !prefix_allows_hash(self.text[..start].chars().next_back())
                || !suffix_allows_hash(self.text[end..].chars().next())
            {
                continue;
            }
            return Some(GitHash { start, end });
        }
        None
    }
}

/// Creates a lazy iterator over eligible full git hashes in `text`.
pub(super) const fn git_hashes(text: &str) -> GitHashes<'_> {
    GitHashes { text, index: 0 }
}

fn prefix_allows_hash(character: Option<char>) -> bool {
    character.is_none_or(|character| {
        !(character.is_alphanumeric() || matches!(character, '_' | '/' | '#' | '&' | '\\'))
    })
}

fn suffix_allows_hash(character: Option<char>) -> bool {
    character
        .is_none_or(|character| !(character.is_alphanumeric() || matches!(character, '_' | '/')))
}
