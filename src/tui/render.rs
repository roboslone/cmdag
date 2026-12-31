//! Convert rendered lines into ratatui text, preserving SGR foreground color.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};

/// Convert SGR-colored text into ratatui spans, keeping the foreground colors
/// the current renderer emits. Other escape sequences are dropped: ratatui
/// draws cells, not escape sequences, so command output must be plain text or
/// SGR color for parity.
pub(crate) fn parse_ansi(line: &str) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::default();
    let mut text = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '[' {
            if !text.is_empty() {
                spans.push(Span::styled(text.clone(), style));
                text.clear();
            }
            let mut j = i + 2;
            let mut params = String::new();
            while j < chars.len() && !('\u{40}'..='\u{7e}').contains(&chars[j]) {
                params.push(chars[j]);
                j += 1;
            }
            if j < chars.len() {
                if chars[j] == 'm' {
                    if params.is_empty() || params == "0" {
                        style = Style::default();
                    } else {
                        for part in params.split(';') {
                            let code: u32 = part.parse().unwrap_or(0);
                            style = match code {
                                0 => Style::default(),
                                1 => style.add_modifier(Modifier::BOLD),
                                2 => style.add_modifier(Modifier::DIM),
                                3 => style.add_modifier(Modifier::ITALIC),
                                4 => style.add_modifier(Modifier::UNDERLINED),
                                30..=37 => style.fg(ansi_color(code - 30)),
                                39 => style.fg(Color::Reset),
                                90..=97 => style.fg(ansi_bright(code - 90)),
                                _ => style,
                            };
                        }
                    }
                }
                i = j + 1;
                continue;
            }
        }
        text.push(chars[i]);
        i += 1;
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    spans
}

fn ansi_color(index: u32) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        _ => Color::White,
    }
}

fn ansi_bright(index: u32) -> Color {
    match index {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

pub(crate) fn to_text(lines: &[String]) -> Text<'_> {
    lines
        .iter()
        .map(|line| Line::from(parse_ansi(line)))
        .collect()
}
