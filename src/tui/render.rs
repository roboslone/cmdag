//! Convert rendered lines into ratatui text, preserving SGR foreground color.

use ansi_to_tui::IntoText as _;
use ratatui::text::Span;

/// Convert ANSI-colored text into ratatui spans, preserving SGR colors/modifiers.
/// `ansi-to-tui` handles named, 256-color, and truecolor SGR and ignores
/// malformed or unsupported escape sequences.
pub(crate) fn parse_ansi(line: &str) -> Vec<Span<'static>> {
    match line.into_text() {
        Ok(text) => text.lines.into_iter().flat_map(|line| line.spans).collect(),
        Err(_) => vec![Span::raw(line.to_string())],
    }
}
