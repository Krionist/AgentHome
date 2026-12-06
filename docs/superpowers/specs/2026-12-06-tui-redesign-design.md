# TUI redesign (style + stat cards)

Goal: restyle the TUI like the reference screenshot (dark true-color theme, rounded panels,
filled status badges, stat cards on top, keycap footer). Layout and logic stay.

## Scope
- In: fixed RGB theme, rounded borders, status badges, stat card row, keycap footer, popups restyled.
- Out: new panels (agent output/logs), configurable themes, new data sources.

## Design
- New `src/theme.rs`: RGB palette consts (background, panel border, text, dim, and one color per
  state: running, stopped, error, doing, review, merge, done) plus helpers
  `panel(title) -> Block` (rounded), `badge(text, color) -> Span`, `keycap(key) -> Span`,
  `card(title, value) -> Paragraph`.
- `ui.rs`: replace the scattered `Color::*` use with theme colors/helpers. State cells
  (`state_cell`) and task status become badges; the footer renders keycaps from the unchanged
  `footer_keys`; popups use `panel`.
- Stat cards: a 3-row strip under the tabs: Agents running/total, Tasks todo/doing,
  Review+Merge count. Values come from existing `App` state (`running`, `tasks`,
  `tasks::effective_status`). Hidden in compact mode (bottom agent pane open).
- Mouse hit areas keep using the list areas from the layout, so they stay correct when the
  strip is added (it only shifts `list_area`).
- Requires a true-color terminal.

## Testing
- Existing 141 tests must pass.
- One unit test: card counts match the task statuses.
- Visual check by running the TUI.
