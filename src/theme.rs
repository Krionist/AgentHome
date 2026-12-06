//! Colors and small widget builders for the TUI (fixed dark true-color theme).

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

pub const BG: Color = Color::Rgb(0x1f, 0x1b, 0x24);
pub const TEXT: Color = Color::Rgb(0xe6, 0xe1, 0xd6);
pub const DIM: Color = Color::Rgb(0x8a, 0x84, 0x94);
pub const BORDER: Color = Color::Rgb(0x5f, 0x86, 0xa8);
pub const ACCENT: Color = Color::Rgb(0x7f, 0xd4, 0xe6);
pub const KEY_BG: Color = Color::Rgb(0x3a, 0x34, 0x45);
pub const RUNNING: Color = Color::Rgb(0xf3, 0xef, 0xb0);
pub const ERROR: Color = Color::Rgb(0xff, 0x8a, 0x8a);
pub const DOING: Color = Color::Rgb(0xf0, 0xc6, 0x6a);
pub const REVIEW: Color = Color::Rgb(0xc6, 0x9b, 0xe6);
pub const MERGE: Color = Color::Rgb(0x7a, 0xa8, 0xf0);
pub const DONE: Color = Color::Rgb(0x6b, 0x66, 0x75);
pub const OK: Color = Color::Rgb(0x9a, 0xe6, 0xa8);

/// Rounded, bordered panel on the theme background. Add `.title(..)` as needed.
pub fn block<'a>() -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER))
        .style(Style::new().bg(BG).fg(TEXT))
}

/// Filled status pill: ` TEXT ` in dark text on `bg`.
pub fn badge(text: &str, bg: Color) -> Span<'static> {
    Span::styled(
        format!(" {text} "),
        Style::new().bg(bg).fg(BG).add_modifier(Modifier::BOLD),
    )
}

/// Keyboard key shown as a small button.
pub fn keycap(key: &str) -> Span<'static> {
    Span::styled(
        format!(" {key} "),
        Style::new().bg(KEY_BG).fg(ACCENT).add_modifier(Modifier::BOLD),
    )
}

/// 3-row stat card: dim title on the left, bold value on the right.
pub fn card(f: &mut Frame, area: Rect, title: &str, value: &str) {
    let inner = usize::from(area.width.saturating_sub(2));
    let pad = inner.saturating_sub(title.chars().count() + value.chars().count() + 2);
    let line = Line::from(vec![
        Span::styled(format!(" {title}"), Style::new().fg(DIM)),
        Span::raw(" ".repeat(pad)),
        Span::styled(
            format!("{value} "),
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
    ]);
    f.render_widget(Paragraph::new(line).block(block()), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_and_keycap_are_padded() {
        assert_eq!(badge("RUNNING", RUNNING).content, " RUNNING ");
        assert_eq!(keycap("q").content, " q ");
    }
}
