//! Rendering.

use crate::app::{App, Node, Step};
use crate::config::{Agent, pretty};
use crate::launch::{self, State};
use crate::prefs;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState,
    Tabs, Wrap,
};

pub fn draw(f: &mut Frame, app: &App) {
    let tabs_h = u16::from(app.config.is_some());
    // Compact mode: with the bottom agent pane open, hide the details panel and the key help.
    let compact = app.viewer_open();
    let (detail_h, help_h) = if compact { (0, 0) } else { (9, 1) };
    let [tabs_area, list_area, detail_area, msg_area, help_area] = Layout::vertical([
        Constraint::Length(tabs_h),
        Constraint::Min(5),
        Constraint::Length(detail_h),
        Constraint::Length(1),
        Constraint::Length(help_h),
    ])
    .areas(f.area());

    if let Some(c) = &app.config {
        let titles: Vec<Line> = c
            .projects
            .iter()
            .map(|p| {
                let agents: Vec<&Agent> = p
                    .agents
                    .iter()
                    .chain(p.repos.iter().flat_map(|r| &r.agents))
                    .collect();
                let run = running(app, &agents);
                let t = if run > 0 {
                    format!(" {} ({run}) ", p.name)
                } else {
                    format!(" {} ", p.name)
                };
                if p.error.is_some() {
                    Line::from(t.red())
                } else {
                    Line::from(t)
                }
            })
            .collect();
        f.render_widget(
            Tabs::new(titles)
                .select(app.tab)
                .highlight_style(Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)),
            tabs_area,
        );
    }

    // Agent list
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
            Line::from("The config cannot be loaded:".red().bold()),
            Line::from(""),
            Line::from(err.as_str()),
            Line::from(""),
            Line::from("Fix it, then press R to reload.".dark_gray()),
        ])
        .wrap(Wrap { trim: false })
        .block(block);
        f.render_widget(p, list_area);
    } else {
        let c = app.config.as_ref().expect("loaded config");
        // For a group row the error comes from its own error field, the rest from the most important agent state.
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
                    let agents: Vec<&Agent> = p.agents.iter().collect();
                    let run = running(app, &agents);
                    let dir = p
                        .dir
                        .file_name()
                        .map_or_else(String::new, |f| f.to_string_lossy().into_owned());
                    let info = if p.agents.is_empty() {
                        format!("(none — press a to create)  {dir}")
                    } else {
                        dir
                    };
                    Row::new(vec![
                        group_mark(p.error.is_some(), &agents),
                        Span::raw("  ── Project agents ──").dark_gray().bold(),
                        Span::raw(info).dark_gray(),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(format!("{run} running")),
                    ])
                }
                Node::ReposHeader(_) => Row::new(vec![
                    Span::raw(""),
                    Span::raw("  ── Repos ────────────").dark_gray().bold(),
                ]),
                Node::ProjectAgent(pi, ai) => agent_row(app, &c.projects[pi].agents[ai], 1, "    "),
                Node::ProjectInstance(pi, ai, n) => {
                    agent_row(app, &c.projects[pi].agents[ai], n, "    ")
                }
                Node::Repo(pi, ri) => {
                    let r = &c.projects[pi].repos[ri];
                    let agents: Vec<&Agent> = r.agents.iter().collect();
                    let run = running(app, &agents);
                    Row::new(vec![
                        group_mark(r.error.is_some(), &agents),
                        Span::raw(format!("  {}{}", arrow(&r.id), r.name)),
                        Span::raw(
                            r.path
                                .file_name()
                                .map_or_else(String::new, |f| f.to_string_lossy().into_owned()),
                        )
                        .dark_gray(),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(""),
                        Span::raw(format!("{run} running")),
                    ])
                }
                Node::Agent(pi, ri, ai) => {
                    agent_row(app, &c.projects[pi].repos[ri].agents[ai], 1, "      ")
                }
                Node::Instance(pi, ri, ai, n) => {
                    agent_row(app, &c.projects[pi].repos[ri].agents[ai], n, "      ")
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
                Constraint::Length(11),
            ],
        )
        .block(block)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .highlight_symbol("› ");
        let mut state = TableState::default().with_selected(Some(app.selected));
        f.render_stateful_widget(table, list_area, &mut state);
    }

    // Details
    let err_line = |e: &str| Line::from(vec!["Error: ".red().bold(), Span::raw(e.to_string())]);
    let details = match (app.selected_node(), app.config.as_ref()) {
        (Some(Node::Project(pi)), Some(c)) => {
            let p = &c.projects[pi];
            let mut lines: Vec<Line> = p.error.iter().map(|e| err_line(e)).collect();
            lines.push(Line::from(vec![
                "Project: ".bold(),
                Span::raw(p.name.clone()),
            ]));
            lines.push(Line::from(vec![
                "File: ".bold(),
                Span::raw(pretty(&p.file)),
            ]));
            lines.push(Line::from(vec![
                "Directory: ".bold(),
                Span::raw(pretty(&p.dir)),
            ]));
            lines.push(Line::from(vec![
                "Repos: ".bold(),
                Span::raw(p.repos.len().to_string()),
            ]));
            lines.push(Line::from(vec![
                "Project agents: ".bold(),
                Span::raw(p.agents.len().to_string()),
            ]));
            lines
        }
        (None | Some(Node::ReposHeader(_)), _) | (_, None) => vec![Line::from(
            "No projects in the config ([[project]] in projects.toml).".dark_gray(),
        )],
        (Some(Node::Repo(pi, ri)), Some(c)) => {
            let r = &c.projects[pi].repos[ri];
            let mut lines: Vec<Line> = r.error.iter().map(|e| err_line(e)).collect();
            lines.push(Line::from(vec!["Repo: ".bold(), Span::raw(r.id.clone())]));
            lines.push(Line::from(vec![
                "Path: ".bold(),
                Span::raw(pretty(&r.path)),
            ]));
            lines.push(Line::from(vec![
                "Agents: ".bold(),
                Span::raw(r.agents.len().to_string()),
            ]));
            lines
        }
        (Some(node), Some(_)) => {
            let (a, n) = app.selected_instance().expect("agent row");
            let mut lines = Vec::new();
            if !a.is_valid() {
                lines.extend(a.errors.iter().map(|e| err_line(e)));
            }
            if let Node::ProjectAgent(pi, _) | Node::ProjectInstance(pi, ..) = node
                && let Some(c) = &app.config
            {
                lines.push(Line::from(vec![
                    "Project: ".bold(),
                    Span::raw(c.projects[pi].name.clone()),
                ]));
            }
            lines.push(Line::from(vec![
                "Agent: ".bold(),
                Span::raw(a.instance_id(n)),
            ]));
            let st = app.state(a, n);
            lines.push(Line::from(vec![
                "State: ".bold(),
                Span::styled(st.label(), style(st)),
            ]));
            let info = launch::info(a, n);
            if st != State::Stopped {
                for (k, v) in [("Task: ", info.task), ("Activity: ", info.activity)] {
                    if let Some(v) = v {
                        lines.push(Line::from(vec![k.bold(), Span::raw(v)]));
                    }
                }
            }
            let role = match (&a.role, &a.role_file) {
                (Some(r), _) => r.trim().lines().next().unwrap_or("").to_string(),
                (None, Some(f)) => format!("(file) {f}"),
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
                "Skills: ".bold(),
                Span::raw(list(&a.skills)),
            ]));
            if let Some(p) = &a.permission_mode {
                lines.push(Line::from(vec![
                    "Permission mode: ".bold(),
                    Span::raw(p.clone()),
                ]));
            }
            lines
        }
    };
    f.render_widget(
        Paragraph::new(details)
            .wrap(Wrap { trim: true })
            .block(Block::default().borders(Borders::ALL).title(" Details ")),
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
        ("Tab", "next project"),
        ("?", "help"),
        ("h/l/Space", "collapse/expand"),
        ("s", "start"),
        ("x", "stop"),
        ("r", "restart"),
        ("⏎", "project/repo: editor / agent: start+attach"),
        ("n", "new instance"),
        ("a", "new agent (project agents/repo)"),
        ("d", "delete"),
        ("E", "types"),
        ("R", "reload config"),
        ("S", "settings"),
        ("q", "quit"),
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
            .title(format!(" New agent: {} ", c.scope));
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
                        Line::from(format!("Type:   {}", c.types[c.sel])),
                        Line::from(format!(
                            "Name:   {}{}",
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
                            "Enter: next / create (prompt may be empty), Esc: cancel".dark_gray(),
                        ),
                    ])
                    .wrap(Wrap { trim: false })
                    .block(block),
                    r,
                );
            }
        }
    }

    if app.help {
        const HELP: &[(&str, &str)] = &[
            ("Navigation", ""),
            ("j / k, ↓ / ↑", "move"),
            ("Tab / Shift+Tab", "switch project tab"),
            ("h / ←, l / →", "collapse / expand the repo"),
            ("Space", "toggle collapse (on an agent: collapse its repo)"),
            ("Agents", ""),
            (
                "Enter",
                "agent: start (if needed) + attach; repo / Project row: open the editor",
            ),
            ("s", "start the agent"),
            ("x", "stop (y/n)"),
            ("r", "restart (re-reads the config)"),
            ("n", "new instance of the selected agent"),
            (
                "a",
                "new agent: on a repo for the repo, on the Project row for the project",
            ),
            ("d", "delete the agent, or stop an instance (y/n)"),
            ("Other", ""),
            ("E", "edit agents.toml (then R)"),
            ("R", "reload the config"),
            ("S", "settings (config path, editor, headroom)"),
            ("?", "this help"),
            ("q / Esc", "quit (agents keep running)"),
            (
                "tmux",
                "prefix ↑/↓ moves focus between the TUI and the agent pane",
            ),
        ];
        let area = f.area();
        let w = 86.min(area.width);
        let h = (HELP.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let mut lines: Vec<Line> = HELP
            .iter()
            .map(|(k, d)| {
                if d.is_empty() {
                    Line::from(Span::styled(*k, Style::new().bold().underlined()))
                } else {
                    Line::from(vec![
                        Span::styled(format!("  {k:<18}"), Style::new().bold().fg(Color::Cyan)),
                        Span::raw(*d),
                    ])
                }
            })
            .collect();
        lines.push(Line::from("Press any key to close".dark_gray()));
        f.render_widget(
            Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Keys ")),
            r,
        );
    }

    if let Some(m) = &app.settings {
        let area = f.area();
        let w = 72.min(area.width);
        let h = 9.min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let installed = prefs::headroom_installed();
        let file = match &m.editing {
            Some(t) if m.sel == 0 => format!("Config file: {t}▏"),
            _ => format!(
                "Config file: {}",
                app.prefs
                    .config_path
                    .as_ref()
                    .map_or_else(|| "(default)".to_string(), |p| pretty(p))
            ),
        };
        let headroom = if installed {
            let mark = if app.prefs.headroom { "[x]" } else { "[ ]" };
            Line::from(format!("{mark} Use Headroom"))
        } else {
            Line::from("[ ] Use Headroom (not installed)".dark_gray())
        };
        let hl = Style::new().add_modifier(Modifier::REVERSED);
        let editor = match (&m.editing, m.sel) {
            (Some(t), 2) => format!("Editor command: {t}▏"),
            _ => format!(
                "Editor command: {}",
                app.prefs.editor.as_deref().unwrap_or("(from config)")
            ),
        };
        let file = match (&m.editing, m.sel) {
            (Some(_), 2) => format!(
                "Config file: {}",
                app.prefs
                    .config_path
                    .as_ref()
                    .map_or_else(|| "(default)".to_string(), |p| pretty(p))
            ),
            _ => file,
        };
        let mut lines = vec![Line::from(file), headroom, Line::from(editor)];
        lines[m.sel] = std::mem::take(&mut lines[m.sel]).patch_style(hl);
        lines.push(Line::from(""));
        lines.push(Line::from(
            "Editor command applies at once; Headroom for agents started afterwards.".dark_gray(),
        ));
        lines.push(Line::from(
            if m.editing.is_some() {
                "Enter: save (empty = default), Esc: cancel"
            } else {
                "j/k: move, Enter/Space: change, Esc: close"
            }
            .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Settings ")),
            r,
        );
    }
}

/// Table row of an agent (`n` = 1) or an additional instance; `indent` shifts the name.
fn agent_row<'a>(app: &App, a: &Agent, n: u32, indent: &str) -> Row<'a> {
    let st = app.state(a, n);
    let (name, model, mcp, skills): (Cell, Cell, Cell, Cell) = if n == 1 {
        (
            Span::raw(format!("{indent}{}", a.name)).bold().into(),
            Span::raw(a.model.clone().unwrap_or_else(|| "-".into())).into(),
            Span::raw(format!("{} MCP", a.mcp.len())).into(),
            Span::raw(format!("{} skill", a.skills.len())).into(),
        )
    } else {
        (
            Span::raw(format!("{indent}  {}~{n}", a.name)).into(),
            Cell::default(),
            Cell::default(),
            Cell::default(),
        )
    };
    Row::new::<Vec<Cell>>(vec![
        mark(st).into(),
        name,
        info_line(a, n, st),
        model,
        mcp,
        skills,
        Span::styled(st.label(), style(st)).into(),
    ])
}

/// Table cell with the agent's task and current activity (empty when not running).
fn info_line(a: &Agent, n: u32, st: State) -> Cell<'static> {
    if matches!(st, State::Stopped | State::Invalid) {
        return Cell::default();
    }
    let info = launch::info(a, n);
    let Some(task) = info.task else {
        return Cell::default();
    };
    let mut spans = vec![Span::raw(task)];
    if let Some(act) = info.activity {
        spans.push(Span::raw(" · ").dark_gray());
        spans.push(Span::raw(act).dark_gray());
    }
    Cell::from(Line::from(spans))
}

/// Number of running instances (including additional ones).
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
