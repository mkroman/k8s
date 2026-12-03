//! Markdown escaping for generated report text.

/// Escapes text for safe inclusion in a generated Markdown table.
#[must_use]
pub fn escape_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '<' | '>' | '@' | '#' | '|' | '`' | '\\' => {
                out.push('\\');
                out.push(character);
            }
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}
