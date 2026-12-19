//! Line-oriented image reference file adapter.

use crate::adapters::staging;
use crate::edit::{EditOutcome, Span, SpanEdit};
use crate::error::LiveError;
use crate::oci::{ImageUpdate, OciReference};

/// A request to update one active image reference line in a text file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRefFileRequest {
    /// Repository-relative path used in diagnostics.
    pub file: String,
    /// Optional 1-based line number; when omitted, exactly one active line is
    /// required.
    pub line: Option<usize>,
    /// Desired tag/digest pin policy.
    pub update: ImageUpdate,
}

/// Typed values observed by [`image_ref_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRefFileObserved {
    /// 1-based line number that was edited.
    pub line: usize,
    /// Line locator used in diagnostics.
    pub locator: String,
    /// Reference before the edit.
    pub before: OciReference,
    /// Reference after the edit.
    pub after: OciReference,
}

/// Updates a single active image reference line.
///
/// Blank lines and whole-line comments are ignored. If `request.line` is set
/// that exact 1-based line must be active; otherwise exactly one active line
/// must exist. Leading/trailing spacing, inline comments, and LF/CRLF line
/// endings are preserved, while the reference is rendered in the canonical
/// form for the selected policy (`repo:tag`, `repo:tag@digest`, or
/// `repo@digest`).
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic for missing/ambiguous lines, invalid
/// references, template expressions, or pin-policy shape violations.
pub fn image_ref_file(
    source: &str,
    request: &ImageRefFileRequest,
) -> Result<EditOutcome<ImageRefFileObserved>, LiveError> {
    let file = &request.file;
    let lines = split_lines(source);
    let line = select_line(file, &lines, request.line)?;
    let token = parse_line_token(file, line)?;
    let current = OciReference::parse(token.text).map_err(|error| {
        LiveError::new(
            file,
            format!("line {}", line.number),
            "complete OCI image reference",
            error.to_string(),
        )
    })?;
    let locator = format!("line {}", line.number);
    let after = staging::updated_image(file, &locator, &current, &request.update)?;
    let replacement = match request.update {
        ImageUpdate::TagOnly { .. } => after.render_tag_only().map_err(|error| {
            LiveError::new(
                file,
                &locator,
                "tag-only rendered reference",
                error.to_string(),
            )
        })?,
        ImageUpdate::TagAndDigest { .. } => after.render_full(),
        ImageUpdate::DigestOnly { .. } => after.render_digest_only().map_err(|error| {
            LiveError::new(
                file,
                &locator,
                "digest-only rendered reference",
                error.to_string(),
            )
        })?,
    };
    let span = Span::new(line.start + token.start, line.start + token.end);
    let mut edits = Vec::new();
    if token.text != replacement {
        edits.push(SpanEdit::new(span, replacement.clone()));
    }
    let edit_set = staging::stage_edits(file, &locator, source, edits)?;
    let edited = staging::apply_verified(file, &locator, &edit_set)?;
    verify_line(file, &locator, &edited, line.number, &replacement)?;
    Ok(EditOutcome {
        observed: ImageRefFileObserved {
            line: line.number,
            locator,
            before: current,
            after,
        },
        edits: edit_set,
    })
}

#[derive(Debug, Clone, Copy)]
struct SourceLine<'source> {
    number: usize,
    start: usize,
    text: &'source str,
}

#[derive(Debug, Clone, Copy)]
struct LineToken<'source> {
    start: usize,
    end: usize,
    text: &'source str,
}

fn split_lines(source: &str) -> Vec<SourceLine<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut number = 1;
    while start < source.len() {
        if let Some(relative) = source[start..].find('\n') {
            let newline = start + relative;
            let text_end = if newline > start && source.as_bytes()[newline - 1] == b'\r' {
                newline - 1
            } else {
                newline
            };
            lines.push(SourceLine {
                number,
                start,
                text: &source[start..text_end],
            });
            start = newline + 1;
            number += 1;
        } else {
            lines.push(SourceLine {
                number,
                start,
                text: &source[start..],
            });
            start = source.len();
        }
    }
    lines
}

fn parse_line_token<'a>(file: &str, line: SourceLine<'a>) -> Result<LineToken<'a>, LiveError> {
    let locator = format!("line {}", line.number);
    let bytes = line.text.as_bytes();
    let mut start = 0;
    while matches!(bytes.get(start), Some(b' ' | b'\t')) {
        start += 1;
    }
    if start >= bytes.len() || bytes[start] == b'#' {
        return Err(LiveError::new(
            file,
            &locator,
            "active image reference line",
            "blank or comment line",
        ));
    }
    let comment = bytes[start..]
        .iter()
        .enumerate()
        .find(|(offset, byte)| {
            **byte == b'#' && matches!(bytes.get(start + *offset - 1), None | Some(b' ' | b'\t'))
        })
        .map(|(offset, _)| start + offset);
    let mut end = comment.unwrap_or(bytes.len());
    while end > start && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end == start {
        return Err(LiveError::new(
            file,
            &locator,
            "active image reference line",
            "empty token",
        ));
    }
    Ok(LineToken {
        start,
        end,
        text: &line.text[start..end],
    })
}

fn select_line<'a>(
    file: &str,
    lines: &'a [SourceLine<'a>],
    requested: Option<usize>,
) -> Result<SourceLine<'a>, LiveError> {
    if let Some(number) = requested {
        let Some(line) = lines.iter().find(|line| line.number == number).copied() else {
            return Err(LiveError::new(
                file,
                format!("line {number}"),
                "an existing active image reference line",
                format!("file has {} lines", lines.len()),
            ));
        };
        parse_line_token(file, line)?;
        return Ok(line);
    }
    let mut active = Vec::new();
    for line in lines {
        if parse_line_token(file, *line).is_ok() {
            active.push(*line);
        }
    }
    match active.as_slice() {
        [] => Err(LiveError::new(
            file,
            "lines",
            "exactly one active image reference line",
            "no active lines",
        )),
        [line] => Ok(*line),
        many => Err(LiveError::new(
            file,
            "lines",
            "exactly one active image reference line",
            format!(
                "{} active lines ({})",
                many.len(),
                many.iter()
                    .map(|line| line.number.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

fn verify_line(
    file: &str,
    locator: &str,
    edited: &str,
    line_number: usize,
    expected: &str,
) -> Result<(), LiveError> {
    let lines = split_lines(edited);
    let Some(line) = lines
        .iter()
        .find(|line| line.number == line_number)
        .copied()
    else {
        return Err(LiveError::new(
            file,
            locator,
            "post-edit image reference line at the same line number",
            "missing line",
        ));
    };
    let token = parse_line_token(file, line)?;
    if token.text == expected {
        Ok(())
    } else {
        Err(LiveError::new(
            file,
            locator,
            format!("post-edit image reference {expected:?}"),
            format!("{:?}", token.text),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::ImageRefFileRequest;
    use crate::digest::Digest;
    use crate::oci::{ImageTag, ImageUpdate};

    const DIGEST_OLD: &str =
        "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";
    const DIGEST_NEW: &str =
        "sha256:4444444444444444444444444444444444444444444444444444444444444444";

    fn tag(value: &str) -> ImageTag {
        ImageTag::parse(value).expect("tag")
    }

    fn digest(value: &str) -> Digest {
        Digest::parse(value).expect("digest")
    }

    #[test]
    fn updates_single_active_line_preserving_comments_final_newline_and_crlf() {
        let source = "\
# kind's default node image for the pinned kind release (v0.33.0). CI pulls the
# prefixed copy through registry.rwx.im and retags it, so kind keeps using its
# normal image reference.
kindest/node:v1.37.0
";
        let expected = source.replace("kindest/node:v1.37.0", "kindest/node:v1.38.0");
        let request = ImageRefFileRequest {
            file: "hack/ci/kind-node-image.txt".to_owned(),
            line: None,
            update: ImageUpdate::tag_only(tag("v1.38.0")),
        };
        let outcome = super::image_ref_file(source, &request).expect("file edit");
        assert_eq!(outcome.observed.line, 4);
        assert_eq!(outcome.observed.locator, "line 4");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let crlf = "# pinned\r\nkindest/node:v1.37.0 # inline comment\r\n";
        let expected = "# pinned\r\nkindest/node:v1.38.0 # inline comment\r\n";
        let outcome = super::image_ref_file(crlf, &request).expect("crlf edit");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let no_final_newline = "kindest/node:v1.37.0";
        let expected = "kindest/node:v1.38.0";
        let outcome = super::image_ref_file(no_final_newline, &request).expect("no newline");
        assert_eq!(outcome.apply().expect("apply"), expected);

        let spaced = "  kindest/node:v1.37.0   # keep me\n";
        let expected = "  kindest/node:v1.38.0   # keep me\n";
        let outcome = super::image_ref_file(spaced, &request).expect("spaced");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    #[test]
    fn canonicalizes_output_for_tag_digest_and_digest_only_policies() {
        let source = "registry.example.com:5000/team/app:v1.0.0\n";
        let request = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: None,
            update: ImageUpdate::tag_and_digest(tag("v1.1.0"), digest(DIGEST_NEW)),
        };
        let outcome = super::image_ref_file(source, &request).expect("tag+digest");
        assert_eq!(
            outcome.apply().expect("apply"),
            format!("registry.example.com:5000/team/app:v1.1.0@{DIGEST_NEW}\n")
        );

        let digest_source = format!("registry.example.com/team/app@{DIGEST_OLD}\n");
        let request = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: None,
            update: ImageUpdate::digest_only(digest(DIGEST_NEW)),
        };
        let outcome = super::image_ref_file(&digest_source, &request).expect("digest-only");
        assert_eq!(
            outcome.apply().expect("apply"),
            format!("registry.example.com/team/app@{DIGEST_NEW}\n")
        );
    }

    #[test]
    fn selects_explicit_line_when_multiple_active_lines_exist() {
        let source = "# first\napp/a:v1\napp/b:v2\n";
        let request = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: Some(3),
            update: ImageUpdate::tag_only(tag("v2.1")),
        };
        let outcome = super::image_ref_file(source, &request).expect("line 3");
        assert_eq!(outcome.observed.line, 3);
        assert_eq!(
            outcome.apply().expect("apply"),
            "# first\napp/a:v1\napp/b:v2.1\n"
        );

        let ambiguous = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: None,
            update: ImageUpdate::tag_only(tag("v2.1")),
        };
        let error = super::image_ref_file(source, &ambiguous).expect_err("ambiguous lines");
        assert!(error.actual.contains("2 active lines"));
    }

    #[test]
    fn rejects_missing_invalid_expression_and_explicit_non_active_line() {
        let request = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: None,
            update: ImageUpdate::tag_only(tag("v2.1")),
        };
        let empty = "# only a comment\n\n";
        let error = super::image_ref_file(empty, &request).expect_err("no active lines");
        assert_eq!(error.actual, "no active lines");

        let bad_ref = "kindest/node:${TAG}\n";
        let error = super::image_ref_file(bad_ref, &request).expect_err("expression ref");
        assert!(error.actual.contains("expression"));

        let comment_line = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: Some(1),
            update: ImageUpdate::tag_only(tag("v2.1")),
        };
        let error = super::image_ref_file("# comment\napp:v1\n", &comment_line)
            .expect_err("explicit comment line rejected");
        assert_eq!(error.actual, "blank or comment line");

        let out_of_range = ImageRefFileRequest {
            line: Some(9),
            ..request
        };
        assert!(super::image_ref_file("app:v1\n", &out_of_range).is_err());

        let digest_denied = format!("app:v1@{DIGEST_OLD}\n");
        let request = ImageRefFileRequest {
            file: "images.txt".to_owned(),
            line: None,
            update: ImageUpdate::tag_only(tag("v2")),
        };
        let error = super::image_ref_file(&digest_denied, &request).expect_err("digest denied");
        assert!(
            error
                .actual
                .contains("tag-only update would remove embedded digest")
        );
    }
}
