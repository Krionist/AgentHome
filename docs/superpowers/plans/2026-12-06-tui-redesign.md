# TUI redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restyle the TUI like the reference screenshot: dark true-color theme, rounded panels, filled status badges, stat cards, keycap footer.

**Architecture:** New `src/theme.rs` holds the RGB palette and small builders (`block`, `badge`, `keycap`, `card`). `src/ui.rs` calls them instead of `Color::*` / `Block::default()`. Spec: `docs/superpowers/specs/2026-12-06-tui-redesign-design.md`. Layout and logic do not change except one new 3-row strip under the tabs.

**Tech Stack:** Rust, ratatui 0.30, crossterm 0.29. Run `cargo test` after every task (baseline: 141 tests pass).

---

### Task 1: theme module

**Files:**
- Create: `src/theme.rs`
- Modify: `src/main.rs` (add `mod theme;` after `mod tasks;`)

- [ ] **Step 1: Write `src/theme.rs` (with its tests)**

```rust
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
```

- [ ] **Step 2: Register the module** — in `src/main.rs` add `mod theme;` after `mod tasks;`.

- [ ] **Step 3: Run** `cargo test` — expected: 142 passed (unused-item warnings are fine until Task 2/3).

- [ ] **Step 4: Commit**

```bash
git add src/theme.rs src/main.rs
git commit -m "feat: theme module (palette, panel, badge, keycap, card)"
```

### Task 2: stat card strip

**Files:** Modify `src/ui.rs` (layout at the top of `draw`, new `stats` fn, tests module at the end).

- [ ] **Step 1: Write the failing test** — in the `tests` module of `src/ui.rs`:

```rust
    #[test]
    fn stats_count_task_statuses() {
        let mut ts = Vec::new();
        for _ in 0..4 {
            tasks::add(&mut ts, "p", "t", "", None).unwrap();
        }
        ts[1].status = Status::Doing;
        ts[2].status = Status::Review;
        ts[3].status = Status::Merge;
        let s = stats(&ts, 2, 5);
        assert_eq!((s.running, s.agents), (2, 5));
        assert_eq!((s.todo, s.doing, s.review), (1, 1, 2));
    }
```

- [ ] **Step 2: Run** `cargo test stats_count` — expected: FAIL (`stats` not defined).

- [ ] **Step 3: Implement** — add to `src/ui.rs` (above `running`):

```rust
struct Stats {
    running: usize,
    agents: usize,
    todo: usize,
    doing: usize,
    /// Review + Merge.
    review: usize,
}

fn stats(ts: &[Task], running: usize, agents: usize) -> Stats {
    let mut s = Stats { running, agents, todo: 0, doing: 0, review: 0 };
    for t in ts.iter().filter(|t| !t.archived) {
        match tasks::effective_status(ts, t) {
            Status::Todo => s.todo += 1,
            Status::Doing => s.doing += 1,
            Status::Review | Status::Merge => s.review += 1,
            Status::Done => {}
        }
    }
    s
}
```

In `draw`, change the layout: add `cards_h = if compact { 0 } else { 3 }` (after `compact` is known) and a new constraint `Constraint::Length(cards_h)` between the tabs and the list; the destructuring becomes `[tabs_area, cards_area, list_area, detail_area, msg_area, help_area]`. After the tabs are rendered, render the strip when `cards_h > 0`:

```rust
    if cards_h > 0
        && let Some(c) = &app.config
    {
        let agents: Vec<&Agent> = c.agents().collect();
        let s = stats(&app.tasks, running(app, &agents), agents.len());
        let cols = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(cards_area);
        theme::card(f, cols[0], "Agents running", &format!("{}/{}", s.running, s.agents));
        theme::card(f, cols[1], "Tasks", &format!("{} todo · {} doing", s.todo, s.doing));
        theme::card(f, cols[2], "Review/Merge", &s.review.to_string());
    }
```

Add `use crate::theme;` to the imports. (`Config::agents()` exists at `src/config.rs:321`; if it only yields one project's agents, sum over `c.projects` instead.)

- [ ] **Step 4: Run** `cargo test` — expected: all pass, incl. `stats_count_task_statuses` and `mouse_click_selects_row_and_wheel_moves` (hit areas still come from the list areas).

- [ ] **Step 5: Commit**

```bash
git add src/ui.rs
git commit -m "feat: stat card strip under the tabs"
```

### Task 3: restyle panels, badges, footer

**Files:** Modify `src/ui.rs`.

- [ ] **Step 1: Panels and background.** Run `sed -i 's/Block::default()/theme::block()/' src/ui.rs` (14 sites; the `.borders(Borders::ALL)` that follows is harmless). At the very start of `draw`, after the `hits` reset, paint the background: `f.render_widget(theme::block().borders(Borders::NONE), f.area());` (theme `block()` sets the bg style; no border).

- [ ] **Step 2: Agent state badges.** Replace `state_cell`, `state_style`, `style` and `mark` colors with the palette:

```rust
fn state_color(st: State, resumable: bool) -> Color {
    match st {
        State::Stopped if resumable => theme::ACCENT,
        State::Stopped => theme::DONE,
        State::Invalid => theme::ERROR,
        State::Idle => theme::OK,
        State::Done => theme::ACCENT,
        State::Working => theme::RUNNING,
        State::Blocked => theme::DOING,
    }
}

fn state_cell(st: State, resumable: bool) -> Cell<'static> {
    let text = state_text(st, resumable).to_uppercase();
    match st {
        // Stopped agents stay quiet: dim text, no pill.
        State::Stopped if !resumable => {
            Span::styled(text, Style::new().fg(theme::DONE)).into()
        }
        _ => theme::badge(&text, state_color(st, resumable)).into(),
    }
}
```

`style(s)` becomes `Style::new().fg(state_color(s, false))` (keep `.bold()` for Working/Blocked), so `mark` keeps working; delete `state_style`. Widen the last column constraint in the table (`Constraint::Length(11)`) to `Length(12)` so ` RUNNING ` fits.

- [ ] **Step 3: Task status colors.** In `task_row`, map: Todo → `theme::TEXT`, Doing → `theme::DOING`, Review → `theme::REVIEW`, Merge → `theme::MERGE`, Done → `theme::DONE`; replace the remaining `Color::DarkGray` in `task_row` with `theme::DONE`.

- [ ] **Step 4: Keycap footer.** In the footer loop replace the span push with:

```rust
    for (k, d) in keys {
        spans.push(theme::keycap(k));
        spans.push(Span::styled(format!(" {d}  "), Style::new().fg(theme::DIM)));
    }
```

Also replace `Color::Cyan` for key names in the help popup (`Style::new().bold().fg(Color::Cyan)` near the `{k:<18}` line) with `theme::ACCENT`, and the tab highlight style with `Style::new().bg(theme::BORDER).fg(theme::BG).add_modifier(Modifier::BOLD)`.

- [ ] **Step 5: Run** `cargo test` — expected: all pass; `cargo build` has no warnings about unused theme items.

- [ ] **Step 6: Look at it.** Run `cargo run` in a true-color terminal; check tabs, card strip, all three boxes, a popup (`n`), the footer, and compact mode (agent pane open hides the cards). Fix any truncated badge or unreadable color.

- [ ] **Step 7: Commit**

```bash
git add src/ui.rs
git commit -m "feat: restyle TUI (rounded panels, badges, keycap footer)"
```
