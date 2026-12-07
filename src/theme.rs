//! Colors and small widget builders for the TUI (follows the Omarchy theme, else a fixed dark one).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::SystemTime;

/// The TUI colors. Follows the current Omarchy theme when there is one, else a fixed dark palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub bg: Color,
    pub text: Color,
    pub dim: Color,
    pub border: Color,
    pub accent: Color,
    pub key_bg: Color,
    pub running: Color,
    pub error: Color,
    pub doing: Color,
    pub review: Color,
    pub merge: Color,
    pub done: Color,
    pub ok: Color,
}

const DEFAULT: Palette = Palette {
    bg: Color::Rgb(0x1f, 0x1b, 0x24),
    text: Color::Rgb(0xe6, 0xe1, 0xd6),
    dim: Color::Rgb(0x8a, 0x84, 0x94),
    border: Color::Rgb(0x5f, 0x86, 0xa8),
    accent: Color::Rgb(0x7f, 0xd4, 0xe6),
    key_bg: Color::Rgb(0x3a, 0x34, 0x45),
    running: Color::Rgb(0xf3, 0xef, 0xb0),
    error: Color::Rgb(0xff, 0x8a, 0x8a),
    doing: Color::Rgb(0xf0, 0xc6, 0x6a),
    review: Color::Rgb(0xc6, 0x9b, 0xe6),
    merge: Color::Rgb(0x7a, 0xa8, 0xf0),
    done: Color::Rgb(0x6b, 0x66, 0x75),
    ok: Color::Rgb(0x9a, 0xe6, 0xa8),
};

static PALETTE: RwLock<Palette> = RwLock::new(DEFAULT);
/// mtime of the colors.toml the current palette came from (None = default palette).
static LOADED: Mutex<Option<SystemTime>> = Mutex::new(None);

/// The active palette.
pub fn pal() -> Palette {
    *PALETTE.read().unwrap_or_else(|e| e.into_inner())
}

/// Omarchy's current theme colors (`$XDG_STATE_HOME/omarchy/current/theme/colors.toml`).
fn omarchy_colors() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/state")))?;
    Some(state.join("omarchy/current/theme/colors.toml"))
}

/// Reloads the palette when the Omarchy theme file changed (cheap: one stat). Call it periodically.
pub fn reload_if_changed() {
    let path = omarchy_colors();
    let mtime = path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if *loaded == mtime {
        return;
    }
    *loaded = mtime;
    let new = path
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map_or(DEFAULT, |t| from_omarchy(&t));
    *PALETTE.write().unwrap_or_else(|e| e.into_inner()) = new;
}

/// Maps an Omarchy `colors.toml` onto the palette; missing or bad keys keep the default.
fn from_omarchy(text: &str) -> Palette {
    let table: toml::Table = text.parse().unwrap_or_default();
    let get = |keys: &[&str], fallback: Color| {
        keys.iter()
            .find_map(|k| table.get(*k)?.as_str().and_then(hex))
            .unwrap_or(fallback)
    };
    let d = DEFAULT;
    let bg = get(&["background"], d.bg);
    let text = get(&["foreground"], d.text);
    Palette {
        bg,
        text,
        dim: if (bg, text) == (d.bg, d.text) {
            d.dim
        } else {
            mix(text, bg, 0.45)
        },
        border: get(&["dark_foreground", "muted"], d.border),
        accent: get(&["accent"], d.accent),
        key_bg: get(&["selection", "lighter_background"], d.key_bg),
        running: get(&["yellow"], d.running),
        error: get(&["red"], d.error),
        doing: get(&["orange", "yellow"], d.doing),
        review: get(&["magenta"], d.review),
        merge: get(&["blue"], d.merge),
        done: get(&["muted"], d.done),
        ok: get(&["green"], d.ok),
    }
}

/// `#rrggbb` -> Rgb.
fn hex(s: &str) -> Option<Color> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// `a` blended toward `b` by `t` (0..1); non-Rgb colors are returned unchanged.
fn mix(a: Color, b: Color, t: f64) -> Color {
    let (Color::Rgb(r, g, bl), Color::Rgb(r2, g2, b2)) = (a, b) else {
        return a;
    };
    let m = |x: u8, y: u8| (f64::from(x) + (f64::from(y) - f64::from(x)) * t).round() as u8;
    Color::Rgb(m(r, r2), m(g, g2), m(bl, b2))
}

pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Braille spinner glyph for the animation frame.
pub fn spinner(frame: u64) -> &'static str {
    SPINNER[(frame % SPINNER.len() as u64) as usize]
}

/// Blends an Rgb color toward `pal().bg` by 0-35 % (sine, ~2 s period); other colors unchanged.
pub fn pulse(c: Color, frame: u64) -> Color {
    let t = ((frame as f64 * 0.1 * std::f64::consts::TAU / 2.0).sin() + 1.0) / 2.0 * 0.35;
    mix(c, pal().bg, t)
}

/// `c` blended 40 % toward `pal().bg` (Rgb only), used for the blocked-badge blink.
pub fn dim(c: Color) -> Color {
    mix(c, pal().bg, 0.4)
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
        .border_style(Style::new().fg(pal().border))
        .style(Style::new().bg(pal().bg).fg(pal().text))
}

/// Filled status pill: ` TEXT ` in the background color on `bg`.
pub fn badge(text: &str, bg: Color) -> Span<'static> {
    Span::styled(
        format!(" {text} "),
        Style::new()
            .bg(bg)
            .fg(pal().bg)
            .add_modifier(Modifier::BOLD),
    )
}

/// Keyboard key shown as a small button.
pub fn keycap(key: &str) -> Span<'static> {
    Span::styled(
        format!(" {key} "),
        Style::new()
            .bg(pal().key_bg)
            .fg(pal().accent)
            .add_modifier(Modifier::BOLD),
    )
}

/// 3-row stat card: dim title on the left, bold value on the right.
/// `extra` is an optional span shown right after the title.
pub fn card(f: &mut Frame, area: Rect, title: &str, value: &str, extra: Option<Span<'static>>) {
    let inner = usize::from(area.width.saturating_sub(2));
    let xw = extra.as_ref().map_or(0, |e| e.content.chars().count() + 1);
    let pad = inner.saturating_sub(title.chars().count() + value.chars().count() + 2 + xw);
    let mut spans = vec![Span::styled(
        format!(" {title}"),
        Style::new().fg(pal().dim),
    )];
    if let Some(e) = extra {
        spans.push(Span::raw(" "));
        spans.push(e);
    }
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(
        format!("{value} "),
        Style::new().fg(pal().text).add_modifier(Modifier::BOLD),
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
        let Color::Rgb(r0, ..) = pal().running else {
            panic!()
        };
        for f in 0..40 {
            let Color::Rgb(r, g, b) = pulse(pal().running, f) else {
                panic!()
            };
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
        assert_eq!(badge("RUNNING", pal().running).content, " RUNNING ");
        assert_eq!(keycap("q").content, " q ");
    }

    #[test]
    fn omarchy_colors_map_with_fallbacks() {
        let p = from_omarchy(
            "background = \"#102030\"\nforeground = \"#f0f0f0\"\nred = \"bad\"\nmuted = \"#445566\"\n",
        );
        assert_eq!(p.bg, Color::Rgb(0x10, 0x20, 0x30));
        assert_eq!(p.border, Color::Rgb(0x44, 0x55, 0x66));
        assert_eq!(p.error, DEFAULT.error);
        assert_eq!(from_omarchy("not toml ["), DEFAULT);
        assert_eq!(hex("#0a0B0c"), Some(Color::Rgb(10, 11, 12)));
        assert_eq!(hex("#fff"), None);
    }
}
