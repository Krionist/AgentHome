//! Kirajzolás.

use crate::app::{App, Node, Step};
use crate::config::{Agent, pretty};
use crate::launch::State;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Wrap,
};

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
        let c = app.config.as_ref().expect("betöltött konfig");
        // Csoportsornál a hibát a saját error mezője adja, a többit a legfontosabb agent állapota.
        let group_mark = |err: bool, agents: &[&Agent]| {
            if err {
                mark(State::Invalid)
            } else {
                mark(
                    agents
                        .iter()
                        .flat_map(|a| app.states(a))
                        .filter(|&s| s != State::Invalid)
                        .max()
                        .unwrap_or(State::Stopped),
                )
            }
        };
        let arrow = |key: &str| {
            if app.collapsed.contains(key) {
                "▸ "
            } else {
                "▾ "
            }
        };
        let rows: Vec<Row> = app
            .rows()
            .into_iter()
            .map(|n| match n {
                Node::Project(pi) => {
                    let p = &c.projects[pi];
                    let agents: Vec<&Agent> = p.repos.iter().flat_map(|r| &r.agents).collect();
                    let run = running(app, &agents);
                    Row::new(vec![
                        group_mark(p.error.is_some(), &agents),
                        Span::raw(format!("{}{}", arrow(&p.name), p.name)).bold(),
                        Span::raw(pretty(&p.file)).dark_gray(),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(format!("{run} fut")),
                    ])
                }
                Node::Repo(pi, ri) => {
                    let r = &c.projects[pi].repos[ri];
                    let agents: Vec<&Agent> = r.agents.iter().collect();
                    let run = running(app, &agents);
                    Row::new(vec![
                        group_mark(r.error.is_some(), &agents),
                        Span::raw(format!("  {}{}", arrow(&r.id), r.name)),
                        Span::raw(pretty(&r.path)).dark_gray(),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(format!("{run} fut")),
                    ])
                }
                Node::Agent(pi, ri, ai) => {
                    let a = &c.projects[pi].repos[ri].agents[ai];
                    let st = app.state(a, 1);
                    Row::new(vec![
                        mark(st),
                        Span::raw(format!("      {}", a.name)).bold(),
                        Span::raw(pretty(&a.dir)),
                        Span::raw(a.model.clone().unwrap_or_else(|| "-".into())),
                        Span::raw(format!("{} MCP", a.mcp.len())),
                        Span::raw(format!("{} skill", a.skills.len())),
                        Span::styled(st.label(), style(st)),
                    ])
                }
                Node::Instance(pi, ri, ai, n) => {
                    let a = &c.projects[pi].repos[ri].agents[ai];
                    let st = app.state(a, n);
                    Row::new(vec![
                        mark(st),
                        Span::raw(format!("        {}~{n}", a.name)),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::styled(st.label(), style(st)),
                    ])
                }
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(1),
                Constraint::Length(28),
                Constraint::Fill(1),
                Constraint::Length(8),
                Constraint::Length(6),
                Constraint::Length(9),
                Constraint::Length(9),
            ],
        )
        .block(block)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .highlight_symbol("› ");
        let mut state = TableState::default().with_selected(Some(app.selected));
        f.render_stateful_widget(table, list_area, &mut state);
    }

    // Részletek
    let err_line = |e: &str| Line::from(vec!["Hiba: ".red().bold(), Span::raw(e.to_string())]);
    let details = match (app.selected_node(), app.config.as_ref()) {
        (None, _) | (_, None) => vec![Line::from(
            "Nincs projekt a konfigban ([[project]] a projects.toml-ban).".dark_gray(),
        )],
        (Some(Node::Project(pi)), Some(c)) => {
            let p = &c.projects[pi];
            let mut lines: Vec<Line> = p.error.iter().map(|e| err_line(e)).collect();
            lines.push(Line::from(vec![
                "Projekt: ".bold(),
                Span::raw(p.name.clone()),
            ]));
            lines.push(Line::from(vec![
                "Fájl: ".bold(),
                Span::raw(pretty(&p.file)),
            ]));
            lines.push(Line::from(vec![
                "Repók: ".bold(),
                Span::raw(p.repos.len().to_string()),
            ]));
            lines
        }
        (Some(Node::Repo(pi, ri)), Some(c)) => {
            let r = &c.projects[pi].repos[ri];
            let mut lines: Vec<Line> = r.error.iter().map(|e| err_line(e)).collect();
            lines.push(Line::from(vec!["Repó: ".bold(), Span::raw(r.id.clone())]));
            lines.push(Line::from(vec![
                "Mappa: ".bold(),
                Span::raw(pretty(&r.path)),
            ]));
            lines.push(Line::from(vec![
                "Agentek: ".bold(),
                Span::raw(r.agents.len().to_string()),
            ]));
            lines
        }
        (Some(Node::Agent(..) | Node::Instance(..)), Some(_)) => {
            let (a, n) = app.selected_instance().expect("agent sor");
            let mut lines = Vec::new();
            if !a.is_valid() {
                lines.extend(a.errors.iter().map(|e| err_line(e)));
            }
            lines.push(Line::from(vec![
                "Agent: ".bold(),
                Span::raw(a.instance_id(n)),
            ]));
            let st = app.state(a, n);
            lines.push(Line::from(vec![
                "Állapot: ".bold(),
                Span::styled(st.label(), style(st)),
            ]));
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
        ("h/l", "csuk/nyit"),
        ("s", "indít"),
        ("x", "leállít"),
        ("r", "újraindít"),
        ("⏎", "indít+csatlakozik"),
        ("n", "új példány"),
        ("e", "editor"),
        ("a", "új agent"),
        ("d", "töröl"),
        ("E", "típusok"),
        ("R", "konfig újratöltés"),
        ("q", "kilép"),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(k, Style::new().bold().fg(Color::Cyan)));
        spans.push(Span::raw(format!(" {d}  ")));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), help_area);

    if let Some(c) = &app.creating {
        let area = f.area();
        let w = 64.min(area.width);
        let h = (c.types.len() as u16 + 4).max(8).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Új agent: {} ", c.repo));
        match c.step {
            Step::Type => {
                let items: Vec<ListItem> =
                    c.types.iter().map(|t| ListItem::new(t.as_str())).collect();
                let list = List::new(items)
                    .block(block)
                    .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
                    .highlight_symbol("› ");
                let mut st = ListState::default().with_selected(Some(c.sel));
                f.render_stateful_widget(list, r, &mut st);
            }
            _ => {
                let cursor = |on: bool| if on { "▏" } else { "" };
                f.render_widget(
                    Paragraph::new(vec![
                        Line::from(format!("Típus:  {}", c.types[c.sel])),
                        Line::from(format!(
                            "Név:    {}{}",
                            c.name,
                            cursor(c.step == Step::Name)
                        )),
                        Line::from(format!(
                            "Prompt: {}{}",
                            c.prompt,
                            cursor(c.step == Step::Prompt)
                        )),
                        Line::from(""),
                        Line::from(
                            "Enter: tovább / létrehoz (a prompt lehet üres), Esc: mégse"
                                .dark_gray(),
                        ),
                    ])
                    .wrap(Wrap { trim: false })
                    .block(block),
                    r,
                );
            }
        }
    }
}

/// Futó példányok száma (a további példányokkal együtt).
fn running(app: &App, agents: &[&Agent]) -> usize {
    agents
        .iter()
        .flat_map(|a| app.states(a))
        .filter(|s| !matches!(s, State::Stopped | State::Invalid))
        .count()
}

fn style(s: State) -> Style {
    match s {
        State::Invalid => Style::new().fg(Color::Red),
        State::Stopped => Style::new().fg(Color::DarkGray),
        State::Idle => Style::new().fg(Color::Green),
        State::Done => Style::new().fg(Color::Cyan),
        State::Working => Style::new().fg(Color::Green).bold(),
        State::Blocked => Style::new().fg(Color::Yellow).bold(),
    }
}

fn mark(s: State) -> Span<'static> {
    let m = match s {
        State::Invalid => "✗",
        State::Stopped => "○",
        State::Idle => "○",
        State::Done => "✓",
        State::Working => "●",
        State::Blocked => "!",
    };
    Span::styled(m, style(s))
}
