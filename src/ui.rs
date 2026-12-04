//! Kirajzolás.

use crate::app::App;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Row, Table, TableState, Wrap};

pub fn draw(f: &mut Frame, app: &App) {
    let [list_area, detail_area, msg_area, help_area] = Layout::vertical([
        Constraint::Min(5),
        Constraint::Length(9),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    // Agent lista
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(" AgentHome ", Style::new().bold()))
        .title_bottom(
            Line::from(format!(" {} ", app.config_path.display()))
                .right_aligned()
                .dark_gray(),
        );
    if let Some(err) = &app.load_error {
        let p = Paragraph::new(vec![
            Line::from("A konfig nem tölthető be:".red().bold()),
            Line::from(""),
            Line::from(err.as_str()),
            Line::from(""),
            Line::from("Javítsd, majd nyomj R-t az újratöltéshez.".dark_gray()),
        ])
        .wrap(Wrap { trim: false })
        .block(block);
        f.render_widget(p, list_area);
    } else {
        let rows: Vec<Row> = app
            .agents()
            .iter()
            .map(|a| {
                let (mark, style) = if !a.is_valid() {
                    ("✗", Style::new().fg(Color::Red))
                } else if app.is_running(a) {
                    ("●", Style::new().fg(Color::Green))
                } else {
                    ("○", Style::new().fg(Color::DarkGray))
                };
                Row::new(vec![
                    Span::styled(mark, style),
                    Span::raw(a.name.clone()).bold(),
                    Span::raw(a.workdir.clone()),
                    Span::raw(a.model.clone().unwrap_or_else(|| "-".into())),
                    Span::raw(format!("{} MCP", a.mcp.len())),
                    Span::raw(format!("{} skill", a.skills.len())),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(1),
                Constraint::Length(16),
                Constraint::Fill(1),
                Constraint::Length(8),
                Constraint::Length(6),
                Constraint::Length(8),
            ],
        )
        .block(block)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .highlight_symbol("› ");
        let mut state = TableState::default().with_selected(Some(app.selected));
        f.render_stateful_widget(table, list_area, &mut state);
    }

    // Részletek
    let details = match app.selected_agent() {
        None => vec![Line::from("Nincs agent a konfigban.".dark_gray())],
        Some(a) => {
            let mut lines = Vec::new();
            if !a.is_valid() {
                for e in &a.errors {
                    lines.push(Line::from(vec![
                        "Hiba: ".red().bold(),
                        Span::raw(e.clone()),
                    ]));
                }
            }
            let role = match (&a.role, &a.role_file) {
                (Some(r), _) => r.trim().lines().next().unwrap_or("").to_string(),
                (None, Some(f)) => format!("(fájl) {f}"),
                _ => "-".into(),
            };
            let list = |v: &Vec<String>| {
                if v.is_empty() {
                    "-".to_string()
                } else {
                    v.join(", ")
                }
            };
            lines.push(Line::from(vec!["Role: ".bold(), Span::raw(role)]));
            lines.push(Line::from(vec![
                "MCP: ".bold(),
                Span::raw(list(&a.mcp)),
                if a.strict_mcp {
                    "  (strict)".dark_gray()
                } else {
                    "".into()
                },
            ]));
            lines.push(Line::from(vec![
                "Skillek: ".bold(),
                Span::raw(list(&a.skills)),
            ]));
            if let Some(p) = &a.permission_mode {
                lines.push(Line::from(vec![
                    "Engedély mód: ".bold(),
                    Span::raw(p.clone()),
                ]));
            }
            lines
        }
    };
    f.render_widget(
        Paragraph::new(details)
            .wrap(Wrap { trim: true })
            .block(Block::default().borders(Borders::ALL).title(" Részletek ")),
        detail_area,
    );

    if let Some((m, is_err)) = &app.message {
        let style = if *is_err {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new().fg(Color::Cyan)
        };
        f.render_widget(
            Paragraph::new(Span::styled(format!(" {m}"), style)),
            msg_area,
        );
    }

    let keys = [
        ("s", "indít"),
        ("x", "leállít"),
        ("r", "újraindít"),
        ("⏎", "csatlakozik"),
        ("e", "editor"),
        ("R", "konfig újratöltés"),
        ("q", "kilép"),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(k, Style::new().bold().fg(Color::Cyan)));
        spans.push(Span::raw(format!(" {d}  ")));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), help_area);
}
