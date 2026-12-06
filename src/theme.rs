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

pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Braille spinner glyph for the animation frame.
pub fn spinner(frame: u64) -> &'static str {
    SPINNER[(frame % SPINNER.len() as u64) as usize]
}

/// Blends an Rgb color toward `BG` by 0-35 % (sine, ~2 s period); other colors unchanged.
pub fn pulse(c: Color, frame: u64) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) = (c, BG) else {
        return c;
    };
    let t = ((frame as f64 * 0.1 * std::f64::consts::TAU / 2.0).sin() + 1.0) / 2.0 * 0.35;
    let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u8;
    Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb))
}

/// `c` blended 40 % toward `BG` (Rgb only), used for the blocked-badge blink.
pub fn dim(c: Color) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) = (c, BG) else {
        return c;
    };
    let mix = |a: u8, b: u8| (f64::from(a) * 0.6 + f64::from(b) * 0.4).round() as u8;
    Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb))
}

/// 8-char moving sparkline; all `▁` when nothing runs.
pub fn wave(frame: u64, running: usize) -> String {
    const L: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let amp = running.min(4) as f64 / 4.0;
    (0..8u64)
        .map(|i| {
            let v = (((frame + i * 3) as f64 * 0.5).sin() + 1.0) / 2.0 * amp;
            L[((v * 7.0).round() as usize).min(7)]
        })
        .collect()
}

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
/// `extra` is an optional span shown right after the title.
pub fn card(f: &mut Frame, area: Rect, title: &str, value: &str, extra: Option<Span<'static>>) {
    let inner = usize::from(area.width.saturating_sub(2));
    let xw = extra.as_ref().map_or(0, |e| e.content.chars().count() + 1);
    let pad = inner.saturating_sub(title.chars().count() + value.chars().count() + 2 + xw);
    let mut spans = vec![Span::styled(format!(" {title}"), Style::new().fg(DIM))];
    if let Some(e) = extra {
        spans.push(Span::raw(" "));
        spans.push(e);
    }
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(
        format!("{value} "),
        Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
    ));
    let line = Line::from(spans);
    f.render_widget(Paragraph::new(line).block(block()), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_wraps() {
        assert_eq!(spinner(0), "⠋");
        assert_eq!(spinner(10), "⠋");
        assert_eq!(spinner(13), SPINNER[3]);
    }

    #[test]
    fn pulse_stays_in_range() {
        let Color::Rgb(r0, ..) = RUNNING else { panic!() };
        for f in 0..40 {
            let Color::Rgb(r, g, b) = pulse(RUNNING, f) else { panic!() };
            assert!(r <= r0 && r >= 0x1f && g >= 0x1b && b >= 0x24);
        }
        assert_eq!(pulse(Color::Red, 5), Color::Red);
    }

    #[test]
    fn wave_shape() {
        assert_eq!(wave(7, 3).chars().count(), 8);
        assert_eq!(wave(7, 0), "▁".repeat(8));
    }

    #[test]
    fn badge_and_keycap_are_padded() {
        assert_eq!(badge("RUNNING", RUNNING).content, " RUNNING ");
        assert_eq!(keycap("q").content, " q ");
    }
}
