//! Rendering.

use crate::app::{App, AssignStep, Node, Step, TaskField};
use crate::config::{Agent, pretty};
use crate::launch::{self, State};
use crate::prefs;
use crate::tasks::{self, DayGroup, Priority, Status, Task};
use crate::theme;
use crate::worktree;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Borders, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Wrap,
};

pub fn draw(f: &mut Frame, app: &App) {
    *app.hits.borrow_mut() = Default::default();
    f.render_widget(theme::block().borders(Borders::NONE), f.area());
    // Compact mode: with the bottom agent pane open, hide the details panel and the key help.
    let compact = app.viewer_open();
    let (detail_h, help_h) = if compact { (0, 0) } else { (9, 1) };
    let cards_h = if compact || app.config.is_none() {
        0
    } else {
        3
    };
    let [cards_area, list_area, detail_area, msg_area, help_area] = Layout::vertical([
        Constraint::Length(cards_h),
        Constraint::Min(5),
        Constraint::Length(detail_h),
        Constraint::Length(1),
        Constraint::Length(help_h),
    ])
    .areas(f.area());

    if cards_h > 0
        && let Some(c) = &app.config
    {
        let agents: Vec<&Agent> = c.agents().collect();
        let s = stats(&app.tasks, running(app, &agents), agents.len());
        let cols = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(cards_area);
        let fg = if s.running == 0 {
            theme::pal().dim
        } else {
            theme::pal().running
        };
        let wave = Span::styled(theme::wave(app.frame(), s.running), Style::new().fg(fg));
        theme::card(
            f,
            cols[0],
            "Agents running",
            &format!("{}/{}", s.running, s.agents),
            Some(wave),
        );
        theme::card(
            f,
            cols[1],
            "Tasks",
            &format!("{} todo · {} doing", s.todo, s.doing),
            None,
        );
        theme::card(f, cols[2], "Review/Merge", &s.review.to_string(), None);
    }

    // Agent list
    let block = theme::block()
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
            Line::from("Fix it, then press Ctrl+R to reload.".dark_gray()),
        ])
        .wrap(Wrap { trim: false })
        .block(block);
        f.render_widget(p, list_area);
    } else {
        let c = app.config.as_ref().expect("loaded config");
        // For a group row the error comes from its own error field, the rest from the most important agent state.
        let group_mark = |err: bool, agents: &[&Agent]| {
            if err {
                mark(State::Invalid, app.frame())
            } else {
                mark(
                    agents
                        .iter()
                        .flat_map(|a| app.states(a))
                        .filter(|&s| s != State::Invalid)
                        .max()
                        .unwrap_or(State::Stopped),
                    app.frame(),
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
        let nodes = app.rows();
        let rows: Vec<Row> = nodes
            .iter()
            .copied()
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
                    Row::new::<Vec<Cell>>(vec![
                        group_mark(p.error.is_some(), &agents).into(),
                        Span::raw("  Project agents").dark_gray().bold().into(),
                        with_git(Span::raw(info).dark_gray(), app.git_stat(&p.dir)).into(),
                        "".into(),
                        "".into(),
                        "".into(),
                        format!("{run} running").into(),
                    ])
                }
                Node::ReposHeader(_) => {
                    Row::new(vec![Span::raw(""), Span::raw("  Repos").dark_gray().bold()])
                }
                Node::ProjectAgent(pi, ai) => agent_row(app, &c.projects[pi].agents[ai], 1, "    "),
                Node::ProjectInstance(pi, ai, n) => {
                    agent_row(app, &c.projects[pi].agents[ai], n, "    ")
                }
                Node::Repo(pi, ri) => {
                    let r = &c.projects[pi].repos[ri];
                    let agents: Vec<&Agent> = r.agents.iter().collect();
                    let run = running(app, &agents);
                    let dir = Span::raw(
                        r.path
                            .file_name()
                            .map_or_else(String::new, |f| f.to_string_lossy().into_owned()),
                    )
                    .dark_gray();
                    Row::new::<Vec<Cell>>(vec![
                        group_mark(r.error.is_some(), &agents).into(),
                        Span::raw(format!("  {}{}", arrow(&r.id), r.name)).into(),
                        with_git(dir, app.git_stat(&r.path)).into(),
                        "".into(),
                        "".into(),
                        "".into(),
                        format!("{run} running").into(),
                    ])
                }
                Node::TasksHeader(pi) => {
                    let name = &c.projects[pi].name;
                    let none = tasks::top_level(&app.tasks, name).is_empty();
                    let arch = tasks::archived_count(&app.tasks, name);
                    let hint = if arch > 0 {
                        if app.show_archived {
                            format!("({arch} archived shown, v: hide)")
                        } else {
                            format!("({arch} archived, v: show)")
                        }
                    } else if none {
                        "(none — press a to create)".into()
                    } else {
                        String::new()
                    };
                    let (title, hint) = if !app.filter.is_empty() {
                        (
                            "  Tasks  ",
                            format!("(filter: {}) {hint}", app.filter)
                                .trim_end()
                                .to_string(),
                        )
                    } else if arch > 0 && !app.show_archived {
                        ("  Tasks  ", hint)
                    } else {
                        ("  Tasks", hint)
                    };
                    Row::new(vec![
                        Span::raw(""),
                        Span::raw(title).dark_gray().bold(),
                        Span::raw(hint).dark_gray(),
                    ])
                }
                Node::DayGroup(pi, g) => {
                    let (collapsed, n) = app.day_group_view(pi, g);
                    let arrow = if collapsed { "▸" } else { "▾" };
                    Row::new(vec![
                        Span::raw(""),
                        Span::styled(
                            format!("  {arrow} {}", g.label(app.today())),
                            if g == DayGroup::Overdue {
                                Style::new().fg(theme::pal().error).bold()
                            } else {
                                Style::new().bold()
                            },
                        ),
                        Span::raw(format!("({n}){}", app.day_group_badge(pi, g))).dark_gray(),
                    ])
                }
                Node::Task(_, id) => match tasks::get(&app.tasks, id) {
                    Some(t) => task_row(app, t),
                    None => Row::new(vec![Span::raw("")]),
                },
                Node::Agent(pi, ri, ai) => {
                    agent_row(app, &c.projects[pi].repos[ri].agents[ai], 1, "      ")
                }
                Node::Instance(pi, ri, ai, n) => {
                    agent_row(app, &c.projects[pi].repos[ri].agents[ai], n, "      ")
                }
            })
            .collect();
        // Three boxes: project agents, repos, tasks. Sections start at their header nodes.
        let at = |f: fn(&Node) -> bool| nodes.iter().position(f).unwrap_or(nodes.len());
        let repos_at = at(|n| matches!(n, Node::ReposHeader(_)));
        let tasks_at = at(|n| matches!(n, Node::TasksHeader(_)));
        let bounds = [(0, repos_at), (repos_at, tasks_at), (tasks_at, nodes.len())];
        let mut rows = rows.into_iter();
        let [a1, a2, a3] = Layout::vertical([
            Constraint::Max((repos_at + 2) as u16),
            Constraint::Max((tasks_at - repos_at + 2) as u16),
            Constraint::Min(3),
        ])
        .areas(list_area);
        let titles = [
            c.projects
                .get(app.tab)
                .map_or(" Project agents ".into(), |p| {
                    format!(" {} · Project agents ", p.name)
                }),
            " Repos ".into(),
            " Tasks ".into(),
        ];
        for (i, ((lo, hi), area)) in bounds.into_iter().zip([a1, a2, a3]).enumerate() {
            let mut b = theme::block()
                .borders(Borders::ALL)
                .title(Span::styled(titles[i].as_str(), Style::new().bold()));
            if i == 2 {
                b = b.title_bottom(
                    Line::from(format!(" {} ", app.config_path.display()))
                        .right_aligned()
                        .dark_gray(),
                );
            }
            let table = Table::new(
                rows.by_ref().take(hi - lo).collect::<Vec<_>>(),
                [
                    Constraint::Length(1),
                    Constraint::Length(28),
                    Constraint::Fill(1),
                    Constraint::Length(8),
                    Constraint::Length(6),
                    Constraint::Length(9),
                    Constraint::Length(12),
                    Constraint::Length(8),
                ],
            )
            .block(b)
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
            let sel = (lo..hi).contains(&app.selected).then(|| app.selected - lo);
            let mut st = TableState::default().with_selected(sel);
            f.render_stateful_widget(table, area, &mut st);
            app.hits
                .borrow_mut()
                .lists
                .push((area, lo, hi - lo, st.offset()));
        }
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
            "No projects yet: press P, then a to add one.".dark_gray(),
        )],
        (Some(Node::TasksHeader(pi)), Some(c)) => {
            let n = app
                .tasks
                .iter()
                .filter(|t| t.project == c.projects[pi].name)
                .count();
            vec![
                Line::from(vec!["Tasks: ".bold(), Span::raw(n.to_string())]),
                Line::from("a: new task".dark_gray()),
                Line::from("A: archive done tasks, v: show/hide archived".dark_gray()),
            ]
        }
        (Some(Node::DayGroup(pi, g)), Some(_)) => {
            let (_, n) = app.day_group_view(pi, g);
            vec![
                Line::from(vec![
                    "Day: ".bold(),
                    Span::raw(g.label(app.today())),
                    Span::raw(format!("  ({n})")).dark_gray(),
                ]),
                Line::from("a: new task on this day, h/l/Space: collapse/expand".dark_gray()),
            ]
        }
        (Some(Node::Task(_, id)), Some(_)) => match tasks::get(&app.tasks, id) {
            Some(t) => task_details(app, t),
            None => Vec::new(),
        },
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
            let session = launch::resumable_session(a, n);
            let resumable = st == State::Stopped && session.is_some();
            lines.push(Line::from(vec![
                "State: ".bold(),
                Span::styled(state_text(st, resumable), state_style(st, resumable)),
            ]));
            if let Some(s) = &session {
                let short: String = s.session_id.chars().take(8).collect();
                lines.push(Line::from(vec![
                    "Session: ".bold(),
                    Span::raw(format!("{short} (resumable)")),
                ]));
            }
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
            .block(theme::block().borders(Borders::ALL).title(" Details ")),
        detail_area,
    );

    if let Some((m, is_err)) = &app.message {
        let style = if *is_err {
            Style::new().fg(theme::pal().doing)
        } else {
            Style::new().fg(theme::pal().accent)
        };
        f.render_widget(
            Paragraph::new(Span::styled(format!(" {m}"), style)),
            msg_area,
        );
    }

    let task_info = match app.selected_node() {
        Some(Node::Task(_, id)) => tasks::get(&app.tasks, id).map(|t| TaskInfo {
            has_children: !tasks::children(&app.tasks, id).is_empty(),
            done: tasks::effective_status(&app.tasks, t) == Status::Done,
            review: matches!(
                tasks::effective_status(&app.tasks, t),
                Status::Review | Status::Merge
            ),
            worktree: t.wt.is_some(),
            has_result: app.has_result(t.id),
            archived: t.archived,
            top_level: t.parent.is_none(),
            filtered: false,
            stopped_instance: false,
        }),
        _ => None,
    };
    let mut task_info = task_info.unwrap_or_default();
    task_info.filtered = !app.filter.is_empty();
    task_info.stopped_instance = matches!(
        app.selected_node(),
        Some(Node::Instance(..) | Node::ProjectInstance(..))
    ) && app
        .selected_instance()
        .is_some_and(|(a, n)| app.state(a, n) == State::Stopped);
    let keys = footer_keys(app.selected_node(), task_info);
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(theme::keycap(k));
        spans.push(Span::styled(
            format!(" {d}  "),
            Style::new().fg(theme::pal().dim),
        ));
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
        let block = theme::block()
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
                            "Enter: next / create (prompt may be empty), Tab/Shift+Tab: field, Esc: cancel".dark_gray(),
                        ),
                    ])
                    .wrap(Wrap { trim: false })
                    .block(block),
                    r,
                );
            }
        }
    }

    if let Some(d) = &app.day_form {
        let r = centered(f.area(), 72, 5);
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(format!("Day: {}▏", d.input)),
                Line::from(""),
                Line::from(
                    "today, tomorrow, YYYY-MM-DD, MM-DD, +N/-N, mon..sun, none. Enter: move, Esc: cancel"
                        .dark_gray(),
                ),
            ])
            .wrap(Wrap { trim: false })
            .block(
                theme::block()
                    .borders(Borders::ALL)
                    .title(format!(" Move task #{} to day ", d.task)),
            ),
            r,
        );
    }

    if let Some(d) = &app.deps_form {
        let h = (d.items.len() as u16 + 4).min(f.area().height);
        let r = centered(f.area(), 72, h);
        f.render_widget(Clear, r);
        let items: Vec<ListItem> = d
            .items
            .iter()
            .filter_map(|&id| tasks::get(&app.tasks, id))
            .map(|t| {
                let mark = if d.checked.contains(&t.id) {
                    "[x]"
                } else {
                    "[ ]"
                };
                let st = tasks::effective_status(&app.tasks, t);
                ListItem::new(Line::from(vec![
                    Span::raw(format!("{mark} #{} {}  ", t.id, t.title)),
                    Span::styled(st.label(), Style::new().fg(theme::pal().done)),
                ]))
            })
            .collect();
        let list = List::new(items)
            .block(
                theme::block()
                    .borders(Borders::ALL)
                    .title(format!(" Task #{} depends on ", d.task))
                    .title_bottom(format!(
                        " {} ",
                        app.search_line().unwrap_or(
                            "/: search, j/k: move, Space: toggle, Enter: save, Esc: cancel".into()
                        )
                    )),
            )
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
        let mut st = ListState::default().with_selected(Some(d.sel));
        f.render_stateful_widget(list, r, &mut st);
    }

    if let Some(d) = &app.filter_form {
        let r = centered(f.area(), 90, 5);
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(format!("Filter: {}▏", d.input)),
                Line::from(""),
                Line::from(
                    "words, @agent, !high/!med/!low, is:open/todo/doing/review/merge/done/blocked/unassigned. Enter: apply (empty: clear), Esc: cancel"
                        .dark_gray(),
                ),
            ])
            .wrap(Wrap { trim: false })
            .block(theme::block().borders(Borders::ALL).title(" Filter tasks ")),
            r,
        );
    }

    if let Some(c) = &app.channel_view {
        draw_channel(f, app, c);
    }

    if let Some(t) = &app.task_form {
        let r = centered(f.area(), 90, 19);
        f.render_widget(Clear, r);
        let cursor = |on: bool| if on { "▏" } else { "" };
        let title = match (t.edit, t.parent) {
            (Some(id), _) => format!(" Edit task #{id} "),
            (None, Some(p)) => format!(" New subtask of #{p}: {} ", t.project),
            (None, None) => format!(
                " New task ({}): {} ",
                t.day
                    .map_or("No date".into(), |d| DayGroup::Day(d).label(app.today())),
                t.project
            ),
        };
        let inner = theme::block().borders(Borders::ALL).title(title);
        let body = inner.inner(r);
        f.render_widget(inner, r);
        let [title_a, desc_a, wt_a, help_a] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(body);
        f.render_widget(
            Paragraph::new(format!(
                "Title: {}{}",
                t.title,
                cursor(t.field == TaskField::Title)
            )),
            title_a,
        );
        let wt_on = t.field == TaskField::Worktree;
        f.render_widget(
            Paragraph::new(format!(
                "{} separate worktree (Tab to this field, Space: toggle)",
                if t.worktree { "[x]" } else { "[ ]" }
            ))
            .style(if wt_on {
                Style::new().cyan()
            } else {
                Style::new()
            }),
            wt_a,
        );
        let on = t.field == TaskField::Description;
        f.render_widget(
            Paragraph::new(format!("{}{}", t.description, cursor(on)))
                .wrap(Wrap { trim: false })
                .block(
                    theme::block()
                        .borders(Borders::ALL)
                        .title(" Description ")
                        .border_style(if on {
                            Style::new().cyan()
                        } else {
                            Style::new()
                        }),
                ),
            desc_a,
        );
        f.render_widget(
            Paragraph::new(
                "Enter: next / save, Tab/Shift+Tab: field, Ctrl+E: edit description in $EDITOR, Esc: cancel"
                    .dark_gray(),
            ),
            help_a,
        );
    }

    if let (Some(a), Some(c)) = (&app.assigning, &app.config) {
        let h = match a.step {
            AssignStep::Agent => a.agents.len() + 1,
            AssignStep::Scope => a.scopes.len(),
            AssignStep::Type => a.types.len(),
            AssignStep::Name => 3,
        } as u16
            + 3;
        let r = centered(f.area(), 64, h.max(6));
        f.render_widget(Clear, r);
        let block = theme::block().borders(Borders::ALL).title(if a.fresh {
            format!(" Assign task #{} (Esc: leave unassigned) ", a.task)
        } else {
            format!(" Assign task #{} ", a.task)
        });
        let list = |items: Vec<ListItem<'static>>, sel: usize| {
            let l = List::new(items)
                .block(block.clone())
                .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
                .highlight_symbol("› ");
            (l, ListState::default().with_selected(Some(sel)))
        };
        match a.step {
            AssignStep::Agent => {
                let mut items: Vec<ListItem> = a
                    .agents
                    .iter()
                    .map(|id| {
                        let st = c.agent(id).map_or(State::Invalid, |ag| app.state(ag, 1));
                        ListItem::new(Line::from(vec![
                            Span::raw(format!("{id}  ")),
                            Span::styled(st.label(), style(st)),
                        ]))
                    })
                    .collect();
                items.push(ListItem::new("+ New agent…"));
                let (l, mut st) = list(items, a.sel);
                f.render_stateful_widget(
                    l.block(block.title_bottom(format!(
                        " {} ",
                        app.search_line().unwrap_or("/: search".into())
                    ))),
                    r,
                    &mut st,
                );
            }
            AssignStep::Scope => {
                let items = a.scopes.iter().map(|s| ListItem::new(s.clone())).collect();
                let (l, mut st) = list(items, a.scope_sel);
                f.render_stateful_widget(
                    l.block(block.title_bottom(format!(
                        " {} ",
                        app.search_line()
                            .unwrap_or("New agent: scope (Tab: next field, /: search)".into())
                    ))),
                    r,
                    &mut st,
                );
            }
            AssignStep::Type => {
                let items = a.types.iter().map(|s| ListItem::new(s.clone())).collect();
                let (l, mut st) = list(items, a.type_sel);
                f.render_stateful_widget(
                    l.block(block.title_bottom(format!(
                        " {} ",
                        app.search_line()
                            .unwrap_or("New agent: type (Tab: next field, /: search)".into())
                    ))),
                    r,
                    &mut st,
                );
            }
            AssignStep::Name => f.render_widget(
                Paragraph::new(vec![
                    Line::from(format!("Scope: {}", a.scopes[a.scope_sel])),
                    Line::from(format!("Type:  {}", a.types[a.type_sel])),
                    Line::from(format!("Name:  {}▏", a.name)),
                    Line::from(
                        "Enter: create + start + assign, Tab/Shift+Tab: field, Esc: cancel"
                            .dark_gray(),
                    ),
                ])
                .block(block),
                r,
            ),
        }
    }

    if app.help {
        let help: &[(&str, &str)] = &[
            ("Navigation", ""),
            ("j / k, ↓ / ↑", "move"),
            ("Tab / Shift+Tab", "next / previous section"),
            ("P", "project picker (a: add project, r: add repo)"),
            ("h / ←, l / →", "collapse / expand the repo"),
            ("Space", "toggle collapse (on an agent: collapse its repo)"),
            ("Agents", ""),
            (
                "Enter",
                "agent: start (if needed) + attach; repo / Project row: open the editor",
            ),
            (
                "G",
                "repo: open lazygit in its directory; Project agents header / project agent: in the project's working directory (off by default: enable in S)",
            ),
            (
                "R",
                "add a repo to the current project (directory, then name)",
            ),
            ("s", "start the agent"),
            ("x", "stop (y/n)"),
            (
                "r",
                "restart (re-reads the config; resumes the saved conversation)",
            ),
            ("c", "send /clear to the agent, then attach"),
            (
                "F",
                "fresh start: forget the saved conversation and start anew (y/n if running)",
            ),
            (
                "n",
                "new instance of the selected agent (always a fresh conversation)",
            ),
            (
                "a",
                "new agent: on a repo for the repo, on the Project row for the project",
            ),
            (
                "d",
                "delete the agent (and its saved sessions); instance: running = stop (its session is kept, row shows `resume`), stopped = forget its session (y/n)",
            ),
            ("Tasks", ""),
            (
                "a",
                "on the Tasks header: new task; on a task: new subtask (then pick an agent, Esc to skip)",
            ),
            (
                "Enter",
                "edit the task (in review or merge: open its result)",
            ),
            ("t", "top-level task: move it to today"),
            (
                "m",
                "move it to another day (today, tomorrow, 2026-12-24, 12-24, +3, mon, none)",
            ),
            ("> / <", "move it one day later / earlier"),
            ("p", "cycle the priority (none, !, !!, !!!)"),
            ("a", "on a day group header: new task on that day"),
            (
                "h / l / Space",
                "on a day group header: collapse / expand it",
            ),
            (
                "Space",
                "task: toggle done; a task in review: approve it (done); in merge: approve the merge (the agent merges, then it is done)",
            ),
            (
                "b",
                "send a task in review, merge or done back to its agent (doing again)",
            ),
            (
                "w",
                "worktree task: show the diff task branch vs main (S: set the diff command)",
            ),
            (
                "o",
                "open the task's Markdown result in the viewer (S: set the viewer)",
            ),
            ("h / l", "task: collapse / expand its subtasks"),
            ("@", "assign the task to an agent (starts it if stopped)"),
            ("d", "delete the task with its subtasks (y/n)"),
            (
                "A",
                "done top-level task: archive it (archived: restore); on the Tasks header: archive all done tasks",
            ),
            ("v", "show / hide archived tasks"),
            (
                "D",
                "top-level task: set what it depends on (j/k, Space: toggle, Enter: save); blocked tasks cannot be assigned",
            ),
            (
                "/",
                "filter the tasks: words, @agent, !high|!med|!low, is:open|todo|doing|review|merge|done|blocked|unassigned",
            ),
            ("Esc", "clear the active filter (quits when there is none)"),
            (
                "/ (in popups)",
                "search a list popup like in vim: type, Enter keeps the match, Esc cancels, n / N next / previous",
            ),
            ("Other", ""),
            ("E", "edit agents.toml (then Ctrl+R)"),
            (
                "M",
                "channel of the selected task, repo (or its agent) or project: members, messages; post as user, @name wakes or starts an agent",
            ),
            (
                "H",
                "history of opened windows (still running) of the project, Tab: all projects; Enter jumps back",
            ),
            (
                "p",
                "agent: predefined prompts (prompts.toml): Enter sends one to the selected running agent",
            ),
            (
                "C",
                "config file menu: pick a toml to edit (j/k, Enter; reloads when saved)",
            ),
            ("Ctrl+R", "reload the config"),
            (
                "S",
                "settings (config path, editor, viewer, diff, headroom, lazygit, idle auto-stop)",
            ),
            ("?", "this help"),
            (
                "q / Esc",
                "quit (agents keep running; Esc clears an active filter first)",
            ),
            ("tmux", tmux_help(app.open_mode())),
        ];
        // Only the section of the selected row: task hints on tasks, agent hints elsewhere.
        let on_tasks = matches!(
            app.selected_node(),
            Some(Node::TasksHeader(_) | Node::DayGroup(..) | Node::Task(..))
        );
        let mut skip = false;
        let help: Vec<_> = help
            .iter()
            .filter(|(k, d)| {
                if d.is_empty() {
                    skip = (*k == "Agents" && on_tasks) || (*k == "Tasks" && !on_tasks);
                }
                !skip
            })
            .collect();
        let area = f.area();
        let w = 112.min(area.width);
        let h = (help.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let mut lines: Vec<Line> = help
            .iter()
            .map(|(k, d)| {
                if d.is_empty() {
                    Line::from(Span::styled(*k, Style::new().bold().underlined()))
                } else {
                    Line::from(vec![
                        Span::styled(
                            format!("  {k:<18}"),
                            Style::new().bold().fg(theme::pal().accent),
                        ),
                        Span::raw(*d),
                    ])
                }
            })
            .collect();
        lines.push(Line::from("Press any key to close".dark_gray()));
        f.render_widget(
            Paragraph::new(lines).block(theme::block().borders(Borders::ALL).title(" Keys ")),
            r,
        );
    }

    if let (Some(sel), Some(c)) = (app.project_menu, &app.config) {
        let area = f.area();
        let w = 52.min(area.width);
        let h = (c.projects.len().max(1) as u16 + 5).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let hl = Style::new().add_modifier(Modifier::REVERSED);
        let mut lines: Vec<Line> = c
            .projects
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let repos = match p.repos.len() {
                    1 => "1 repo".to_string(),
                    n => format!("{n} repos"),
                };
                let l = Line::from(vec![
                    Span::raw(format!(" {}  ", p.name)),
                    Span::styled(repos, Style::new().dark_gray()),
                ]);
                if i == sel { l.patch_style(hl) } else { l }
            })
            .collect();
        if c.projects.is_empty() {
            lines.push(Line::from(" No projects yet".dark_gray()));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(
            app.search_line()
                .unwrap_or(
                    "/: search, j/k: move, Enter: open, a: add project, r: add repo, Esc: cancel"
                        .into(),
                )
                .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::block().borders(Borders::ALL).title(" Projects ")),
            r,
        );
    }

    if let Some(pf) = &app.project_form {
        let drop = hint_lines(app);
        let r = centered(f.area(), 80, 7 + drop.len() as u16);
        f.render_widget(Clear, r);
        let title = match pf
            .project
            .and_then(|i| app.config.as_ref()?.projects.get(i))
        {
            Some(p) => format!(" New repo in {} ", p.name),
            None => " New project ".to_string(),
        };
        let what = if pf.project.is_some() {
            "Repo"
        } else {
            "Project"
        };
        let field = |label: String, v: &str, on: bool| {
            let l = Line::from(format!("{label}{v}{}", if on { "▏" } else { "" }));
            if on { l } else { l.dark_gray() }
        };
        let help = if pf.naming {
            "Enter: add, Tab/Shift+Tab: field, Esc: back to the directory"
        } else if pf.project.is_some() {
            "The repo's directory (~ allowed). Tab: complete (several: pick, Enter), Enter: next, Esc: cancel"
        } else {
            "Working directory of the project agents (~ allowed). Tab: complete (several: pick, Enter), Enter: next, Esc: cancel"
        };
        let mut lines = vec![field("Directory: ".into(), &pf.dir, !pf.naming)];
        lines.extend(drop);
        lines.push(field(format!("{what} name: "), &pf.name, pf.naming));
        lines.push(Line::from(""));
        lines.push(Line::from(help.dark_gray()));
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::block().borders(Borders::ALL).title(title)),
            r,
        );
    }

    if let Some(sel) = app.config_menu {
        let files = app.config_files();
        let area = f.area();
        let w = 72.min(area.width);
        let h = (files.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let hl = Style::new().add_modifier(Modifier::REVERSED);
        let mut lines: Vec<Line> = files
            .iter()
            .enumerate()
            .map(|(i, (_, p))| {
                let l = Line::from(pretty(p));
                if i == sel { l.patch_style(hl) } else { l }
            })
            .collect();
        lines.push(Line::from(""));
        lines.push(Line::from(
            app.search_line()
                .unwrap_or(
                    "/: search, j/k: move, Enter: edit (reloads when saved), Esc: cancel".into(),
                )
                .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines)
                .block(theme::block().borders(Borders::ALL).title(" Config files ")),
            r,
        );
    }

    if let Some((prompts, sel)) = &app.prompt_menu {
        let area = f.area();
        let w = 72.min(area.width);
        let h = (prompts.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let hl = Style::new().add_modifier(Modifier::REVERSED);
        let mut lines: Vec<Line> = prompts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let l = Line::from(format!("{}: {}", p.name, p.text.replace('\n', " ")));
                if i == *sel { l.patch_style(hl) } else { l }
            })
            .collect();
        lines.push(Line::from(""));
        lines.push(Line::from(
            app.search_line()
                .unwrap_or(
                    "/: search, j/k: move, Enter: send to the selected agent, Esc: cancel".into(),
                )
                .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines).block(theme::block().borders(Borders::ALL).title(" Prompts ")),
            r,
        );
    }

    if let Some(m) = &app.history_menu {
        let (list, sel) = (m.shown(), &m.sel);
        let area = f.area();
        let w = 72.min(area.width);
        let h = (list.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let hl = Style::new().add_modifier(Modifier::REVERSED);
        let mut lines: Vec<Line> = list
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let l = Line::from(s.as_str());
                if i == *sel { l.patch_style(hl) } else { l }
            })
            .collect();
        lines.push(Line::from(""));
        lines.push(Line::from(
            app.search_line()
                .unwrap_or(
                    "/: search, j/k: move, Tab: project/all, Enter: jump to the window, Esc: cancel"
                        .into(),
                )
                .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines).block(theme::block().borders(Borders::ALL).title(if m.all {
                " Opened windows: all "
            } else {
                " Opened windows: project "
            })),
            r,
        );
    }

    if let Some(m) = &app.settings {
        let area = f.area();
        let w = 100.min(area.width);
        let drop = hint_lines(app);
        let h = (19 + drop.len() as u16).min(area.height);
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
        let diff = match (&m.editing, m.sel) {
            (Some(t), 5) => format!("Diff command: {t}▏"),
            _ => format!(
                "Diff command: {}",
                app.prefs.diff.as_deref().unwrap_or("(git diff in a pager)")
            ),
        };
        let viewer = match (&m.editing, m.sel) {
            (Some(t), 3) => format!("Markdown viewer: {t}▏"),
            _ => format!(
                "Markdown viewer: {}",
                app.prefs
                    .viewer
                    .as_deref()
                    .unwrap_or("(auto: glow, mdcat, bat, less)")
            ),
        };
        // `file` shows the typed text only while the config row itself is edited.
        let file = match (&m.editing, m.sel) {
            (Some(_), 1..) => format!(
                "Config file: {}",
                app.prefs
                    .config_path
                    .as_ref()
                    .map_or_else(|| "(default)".to_string(), |p| pretty(p))
            ),
            _ => file,
        };
        let mode = app.open_mode();
        let mut lines = vec![
            Line::from(file),
            headroom,
            Line::from(editor),
            Line::from(viewer),
            Line::from(format!("Open mode: {} ({})", mode.name(), mode.describe())),
            Line::from(diff),
            Line::from(format!(
                "{} Lazygit (G on a repo)",
                if app.prefs.lazygit { "[x]" } else { "[ ]" }
            )),
            Line::from(format!(
                "{} Stop idle agents (resumed on the next tag or task)",
                if app.prefs.idle_stop { "[x]" } else { "[ ]" }
            )),
            Line::from(match (&m.editing, m.sel) {
                (Some(t), 8) => format!("Idle minutes: {t}▏"),
                _ => format!("Idle minutes: {}", app.prefs.idle_minutes()),
            }),
            Line::from(format!(
                "{} Stop the longest-waiting agent when RAM use is high",
                if app.prefs.mem_stop { "[x]" } else { "[ ]" }
            )),
            Line::from(match (&m.editing, m.sel) {
                (Some(t), 10) => format!("RAM threshold %: {t}▏"),
                _ => format!("RAM threshold %: {}", app.prefs.mem_percent()),
            }),
            Line::from(format!(
                "{} Refuse MCP agent starts (create, tag) at the RAM threshold",
                if app.prefs.mem_block { "[x]" } else { "[ ]" }
            )),
        ];
        lines[m.sel] = std::mem::take(&mut lines[m.sel]).patch_style(hl);
        if m.sel == 0 {
            lines.splice(1..1, drop);
        }
        lines.push(Line::from(""));
        lines.push(Line::from(
            "Editor, viewer, diff and open mode apply at once; Headroom for agents started afterwards."
                .dark_gray(),
        ));
        lines.push(Line::from(
            "Diff (w on a worktree task): e.g. `delta`, `lazygit`, `git difftool {base} {branch}`; without {base}/{branch} `base...branch` is appended."
                .dark_gray(),
        ));
        lines.push(Line::from(
            if m.editing.is_some() {
                "Enter: save (empty = default), Tab: complete a config file path, Esc: cancel"
            } else {
                "j/k: move, Enter/Space: change, Esc: close"
            }
            .dark_gray(),
        ));
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::block().borders(Borders::ALL).title(" Settings ")),
            r,
        );
    }
}

/// The tmux line of the `?` help for the current open mode.
pub fn tmux_help(mode: prefs::OpenMode) -> &'static str {
    match mode {
        prefs::OpenMode::Popup => "prefix d closes the popup (back to the TUI)",
        prefs::OpenMode::Window => "prefix n/p/w switch windows (back to the TUI)",
        prefs::OpenMode::Pane => "prefix ↑/↓ moves focus between the TUI and the agent pane",
        prefs::OpenMode::Side => "prefix ←/→ moves focus between the TUI and the agent pane",
    }
}

/// A `w`x`h` rectangle in the middle of `area` (clamped to it).
/// The path completion dropdown: up to 8 candidates around the selected one (highlighted).
fn hint_lines(app: &App) -> Vec<Line<'static>> {
    const MAX: usize = 8;
    let (h, sel) = (&app.path_hints, app.hint_sel);
    let start = sel.saturating_sub(MAX - 1).min(h.len().saturating_sub(MAX));
    h.iter()
        .enumerate()
        .skip(start)
        .take(MAX)
        .map(|(i, n)| {
            let l = Line::from(format!("  {n}").cyan());
            if i == sel { l.reversed() } else { l }
        })
        .collect()
}

/// The channel popup: members (with state) on the left, the newest messages on the right, input below.
fn draw_channel(f: &mut Frame, app: &App, c: &crate::app::ChannelView) {
    let area = f.area();
    let r = centered(area, area.width * 9 / 10, area.height * 8 / 10);
    f.render_widget(Clear, r);
    let block = theme::block()
        .borders(Borders::ALL)
        .title(format!(" #{} ", c.channel));
    let body = block.inner(r);
    f.render_widget(block, r);
    let [top, input, help] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(body);
    let [left, right] =
        Layout::horizontal([Constraint::Length(30), Constraint::Min(10)]).areas(top);

    let mut members: Vec<Line> = vec![Line::from("Members".bold())];
    match app
        .config
        .as_ref()
        .map(|cfg| crate::channel::members(cfg, &app.tasks, &c.channel).map(|v| (cfg, v)))
    {
        Some(Ok((cfg, v))) => {
            for a in v {
                let st = State::of(cfg, a, 1, &app.running);
                members.push(Line::from(vec![
                    mark(st, app.frame()),
                    Span::raw(" "),
                    Span::styled(a.id.clone(), style(st)),
                ]));
            }
            if members.len() == 1 {
                members.push(Line::from("none".dark_gray()));
            }
        }
        Some(Err(e)) => members.push(Line::from(format!("{e:#}").red())),
        None => {}
    }
    f.render_widget(Paragraph::new(members).wrap(Wrap { trim: false }), left);

    // Wrapped by hand so the newest line can be kept at the bottom.
    let w = right.width.saturating_sub(3).max(1) as usize;
    let mut lines: Vec<Line> = Vec::new();
    for m in &c.messages {
        let head = crate::channel::format(&crate::channel::Message {
            text: String::new(),
            ..m.clone()
        });
        lines.push(Line::from(
            head.trim_end_matches([':', ' '])
                .to_string()
                .fg(if m.from == crate::channel::USER {
                    theme::pal().accent
                } else {
                    theme::pal().running
                }),
        ));
        for l in m.text.lines() {
            let chars: Vec<char> = l.chars().collect();
            for chunk in chars.chunks(w).map(|c| c.iter().collect::<String>()) {
                let spans: Vec<Span> = chunk
                    .split_inclusive(' ')
                    .map(|word| {
                        if word.starts_with('@') {
                            Span::styled(
                                word.to_string(),
                                Style::new().fg(theme::pal().doing).bold(),
                            )
                        } else {
                            Span::raw(word.to_string())
                        }
                    })
                    .collect();
                lines.push(Line::from(spans));
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line::from("no messages yet".dark_gray()));
    }
    let h = right.height as usize;
    let end = lines
        .len()
        .saturating_sub(c.scroll as usize)
        .max(h.min(lines.len()));
    let start = end.saturating_sub(h);
    f.render_widget(
        Paragraph::new(lines[start..end].to_vec()),
        Rect {
            x: right.x + 2,
            width: right.width.saturating_sub(2),
            ..right
        },
    );

    f.render_widget(Paragraph::new(format!("> {}▏", c.input)), input);
    f.render_widget(
        Paragraph::new(
            "Enter: post as user (@name tags: wakes or starts the agent), Tab: global/this, ↑/↓ PgUp/PgDn: scroll, Esc: close"
                .dark_gray(),
        ),
        help,
    );
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Table row of a task: checkbox in the name column, title (+ progress, assignee) after it.
fn task_row<'a>(app: &App, t: &Task) -> Row<'a> {
    let st = tasks::effective_status(&app.tasks, t);
    let (m, color) = match st {
        Status::Todo => ("[ ]".to_string(), theme::pal().text),
        Status::Doing => (
            format!("[{}]", theme::spinner(app.frame())),
            theme::pal().doing,
        ),
        Status::Review => ("[?]".to_string(), theme::pal().review),
        Status::Merge => ("[M]".to_string(), theme::pal().merge),
        Status::Done => ("[x]".to_string(), theme::pal().done),
    };
    let indent = if t.parent.is_some() { "      " } else { "    " };
    let fold = match tasks::children(&app.tasks, t.id).is_empty() {
        true => "",
        false if app.collapsed.contains(&format!("task:{}", t.id)) => "▸ ",
        false => "▾ ",
    };
    let title_style = if t.archived {
        Style::new()
            .fg(theme::pal().done)
            .add_modifier(Modifier::DIM)
    } else if st == Status::Done {
        Style::new().fg(theme::pal().done)
    } else {
        Style::new()
    };
    let arch = if t.archived { "▣ " } else { "" };
    let mut spans = vec![Span::styled(format!("{fold}{arch}"), title_style)];
    if t.parent.is_none() && t.priority != Priority::None {
        spans.push(Span::styled(
            format!("{} ", t.priority.mark()),
            Style::new().fg(priority_color(t.priority)).bold(),
        ));
    }
    spans.push(Span::styled(t.title.clone(), title_style));
    if app.has_result(t.id) {
        spans.push(Span::raw(" ▤").dark_gray().add_modifier(Modifier::DIM));
    }
    let badge = tasks::clock_badge(tasks::time_totals(&app.tasks, t.id, tasks::now()).active);
    if !badge.is_empty() {
        spans.push(Span::raw(badge).dark_gray());
    }
    let blocked = tasks::blocked_badge(&app.tasks, t);
    if !blocked.is_empty() {
        spans.push(Span::styled(
            blocked,
            Style::new()
                .fg(theme::pal().error)
                .add_modifier(Modifier::DIM),
        ));
    }
    if let Some((d, n)) = tasks::progress(&app.tasks, t.id) {
        spans.push(Span::raw(format!("  {d}/{n}")).dark_gray());
    }
    if let Some(a) = &t.assignee {
        spans.push(Span::raw(format!("  {a}")).dark_gray());
    }

    let st_color = match st {
        Status::Todo => theme::pal().text,
        Status::Doing => theme::pal().doing,
        Status::Review => theme::pal().review,
        Status::Merge => theme::pal().merge,
        Status::Done => theme::pal().done,
    };
    Row::new::<Vec<Cell>>(vec![
        Cell::from(""),
        Span::styled(format!("{indent}{m}"), Style::new().fg(color)).into(),
        Line::from(spans).into(),
        Cell::from(""),
        Cell::from(""),
        Cell::from(""),
        if t.archived {
            Span::styled("archived", Style::new().fg(theme::pal().done)).into()
        } else {
            Span::styled(st.label(), Style::new().fg(st_color)).into()
        },
    ])
}

fn priority_color(p: Priority) -> Color {
    match p {
        Priority::High => theme::pal().error,
        Priority::Med => theme::pal().doing,
        Priority::Low | Priority::None => theme::pal().accent,
    }
}

/// Details panel lines of a task.
fn task_details(app: &App, t: &Task) -> Vec<Line<'static>> {
    let st = tasks::effective_status(&app.tasks, t);
    let label = st.label();
    let mut lines = vec![
        Line::from(vec![
            format!("Task #{}: ", t.id).bold(),
            Span::raw(t.title.clone()),
        ]),
        Line::from(vec![
            "Description: ".bold(),
            if t.description.is_empty() {
                "-".dark_gray()
            } else {
                Span::raw(t.description.clone())
            },
        ]),
        Line::from(vec!["Status: ".bold(), Span::raw(label)]),
    ];
    if t.parent.is_none() {
        lines.push(Line::from(vec![
            "Day: ".bold(),
            match t.day {
                Some(d) => Span::raw(tasks::DayGroup::Day(d).label(app.today())),
                None => "-".dark_gray(),
            },
        ]));
        lines.push(Line::from(vec![
            "Priority: ".bold(),
            Span::raw(t.priority.label()),
        ]));
    }
    if t.archived {
        lines.push(Line::from(vec!["Archived: ".bold(), Span::raw("yes")]));
    }
    if let Some((d, n)) = tasks::progress(&app.tasks, t.id) {
        lines.push(Line::from(vec![
            "Progress: ".bold(),
            Span::raw(format!("{d}/{n} subtasks done")),
        ]));
    }
    lines.push(Line::from(vec![
        "Assignee: ".bold(),
        Span::raw(t.assignee.clone().unwrap_or_else(|| "-".into())),
    ]));
    if let Some(p) = t.parent.and_then(|id| tasks::get(&app.tasks, id)) {
        lines.push(Line::from(vec![
            "Parent: ".bold(),
            Span::raw(format!("#{}: {}", p.id, p.title)),
        ]));
    }
    for line in tasks::dependency_lines(&app.tasks, t) {
        let (head, rest) = line.split_once(": ").unwrap_or((&line, ""));
        lines.push(Line::from(vec![
            format!("{head}: ").bold(),
            Span::raw(rest.to_string()),
        ]));
    }
    if let Some(line) = tasks::time_line(&tasks::time_totals(&app.tasks, t.id, tasks::now())) {
        lines.push(Line::from(line));
    }
    if let Some(line) = tasks::tokens_line(&tasks::token_totals(&app.tasks, t.id)) {
        lines.push(Line::from(line));
    }
    if let Some(f) = tasks::existing_result(&app.results_dir, t.id) {
        lines.push(Line::from(vec!["Result: ".bold(), Span::raw(pretty(&f))]));
    }
    lines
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
            Cell::from(""),
            Cell::from(""),
            Cell::from(""),
        )
    };
    Row::new::<Vec<Cell>>(vec![
        mark(st, app.frame()).into(),
        name,
        info_line(app, a, n, st),
        model,
        mcp,
        skills,
        state_cell(st, is_resumable(a, n, st), app.frame()),
        Span::raw(app.mem(a, n).map_or(String::new(), mem_label))
            .dark_gray()
            .into_right_aligned_line()
            .into(),
    ])
}

/// `512M`, `1.3G` (from KiB).
fn mem_label(kib: u64) -> String {
    match kib / 1024 {
        m if m >= 1024 => format!("{:.1}G", m as f64 / 1024.0),
        m => format!("{m}M"),
    }
}

/// `label` followed by the git badges: `●N` uncommitted, `↑N` to push, `↓N` to pull (zeros hidden).
fn with_git(label: Span<'static>, st: Option<worktree::GitStat>) -> Line<'static> {
    let mut spans = vec![label];
    let p = theme::pal();
    if let Some(st) = st {
        for (n, icon, color) in [
            (st.dirty, "●", p.doing),
            (st.ahead, "↑", p.ok),
            (st.behind, "↓", p.error),
        ] {
            if n > 0 {
                spans.push(Span::styled(format!(" {icon}{n}"), Style::new().fg(color)));
            }
        }
    }
    Line::from(spans)
}

/// Whether the stopped instance has a saved session to resume (false for running ones).
fn is_resumable(a: &Agent, n: u32, st: State) -> bool {
    st == State::Stopped && launch::resumable_session(a, n).is_some()
}

/// State column text: a stopped instance with a resumable session shows `resume`.
fn state_text(st: State, resumable: bool) -> &'static str {
    if st == State::Stopped && resumable {
        "resume"
    } else {
        st.label()
    }
}

fn state_style(st: State, resumable: bool) -> Style {
    if st == State::Stopped && resumable {
        Style::new().fg(theme::pal().accent).dim()
    } else {
        style(st)
    }
}

fn state_color(st: State, resumable: bool) -> Color {
    match st {
        State::Stopped if resumable => theme::pal().accent,
        State::Stopped => theme::pal().done,
        State::Invalid => theme::pal().error,
        State::Idle => theme::pal().ok,
        State::Done => theme::pal().accent,
        State::Working => theme::pal().running,
        State::Blocked => theme::pal().doing,
    }
}

fn state_cell(st: State, resumable: bool, frame: u64) -> Cell<'static> {
    let text = state_text(st, resumable).to_uppercase();
    match st {
        // Stopped agents stay quiet: dim text, no pill.
        State::Stopped if !resumable => {
            Span::styled(text, Style::new().fg(theme::pal().done)).into()
        }
        State::Working => {
            theme::badge(&text, theme::pulse(state_color(st, resumable), frame)).into()
        }
        State::Blocked => {
            let c = state_color(st, resumable);
            let c = if (frame / 5) % 2 == 1 {
                theme::dim(c)
            } else {
                c
            };
            theme::badge(&text, c).into()
        }
        _ => theme::badge(&text, state_color(st, resumable)).into(),
    }
}

/// Table cell with the agent's task and current activity (empty when not running).
/// For the agent's own row (not instances), the assigned unfinished task is shown as `#id `.
fn info_line(app: &App, a: &Agent, n: u32, st: State) -> Cell<'static> {
    let mut spans = Vec::new();
    if n == 1
        && let Some(t) = app.tasks.iter().find(|t| {
            t.assignee.as_deref() == Some(a.id.as_str())
                && tasks::effective_status(&app.tasks, t) != Status::Done
        })
    {
        spans.push(Span::styled(
            format!("#{} ", t.id),
            Style::new().fg(theme::pal().accent),
        ));
    }
    if !matches!(st, State::Stopped | State::Invalid) {
        let info = launch::info(a, n);
        if let Some(task) = info.task {
            spans.push(Span::raw(task));
            if let Some(act) = info.activity {
                spans.push(Span::raw(" · ").dark_gray());
                spans.push(Span::raw(act).dark_gray());
            }
        }
    }
    Cell::from(Line::from(spans))
}

/// What `footer_keys` needs to know about the selected task.
#[derive(Clone, Copy, Default)]
struct TaskInfo {
    has_children: bool,
    /// Effective status is done.
    done: bool,
    /// Effective status is review.
    review: bool,
    /// The task has a result file.
    has_result: bool,
    /// The task has a git worktree (`w` shows its diff).
    worktree: bool,
    archived: bool,
    top_level: bool,
    /// A Tasks filter is active.
    filtered: bool,
    /// The selected instance (~N) is not running (`d` forgets its saved session).
    stopped_instance: bool,
}

/// The keys that make sense for the selected row (the footer shows only these), plus the global ones.
fn footer_keys(node: Option<Node>, task: TaskInfo) -> Vec<(&'static str, &'static str)> {
    let mut keys: Vec<(&'static str, &'static str)> = match node {
        Some(Node::Project(_)) => vec![("a", "new project agent"), ("⏎", "editor")],
        Some(Node::Repo(..)) => vec![
            ("⏎", "editor"),
            ("a", "new agent"),
            ("h/l/Space", "collapse/expand"),
        ],
        Some(Node::Agent(..) | Node::ProjectAgent(..)) => vec![
            ("⏎", "start+attach"),
            ("s", "start"),
            ("x", "stop"),
            ("r", "restart"),
            ("c", "/clear + attach"),
            ("F", "fresh start"),
            ("n", "new instance"),
            ("a", "new agent"),
            ("d", "delete"),
        ],
        Some(Node::Instance(..) | Node::ProjectInstance(..)) => vec![
            ("⏎", "attach"),
            ("x", "stop"),
            ("r", "restart"),
            ("c", "/clear + attach"),
            ("F", "fresh start"),
            (
                "d",
                if task.stopped_instance {
                    "forget"
                } else {
                    "stop"
                },
            ),
        ],
        Some(Node::TasksHeader(_)) => vec![
            ("a", "new task"),
            ("A", "archive done"),
            ("v", "show/hide archived"),
            ("/", "filter"),
        ],
        Some(Node::DayGroup(..)) => vec![
            ("a", "new task"),
            ("h/l", "collapse"),
            ("v", "show/hide archived"),
            ("/", "filter"),
        ],
        Some(Node::Task(..)) => {
            let mut v = vec![
                ("a", "new subtask"),
                ("⏎", "edit"),
                (
                    "Space",
                    if task.review {
                        "approve"
                    } else {
                        "done/undone"
                    },
                ),
                ("g", "assign"),
                ("d", "delete"),
            ];
            if (task.review || task.done) && !task.has_children {
                v.push(("b", "send back"));
            }
            if task.has_result {
                v.push(("o", "view result"));
            }
            if task.worktree && !task.done {
                v.push(("w", "diff"));
            }
            if task.top_level {
                v.extend([
                    ("t", "today"),
                    ("m", "move"),
                    ("</>", "day"),
                    ("p", "priority"),
                    ("D", "deps"),
                ]);
            }
            if task.has_children {
                v.push(("h/l", "collapse/expand"));
            }
            if task.archived && task.top_level {
                v.push(("A", "unarchive"));
            } else if task.done && task.top_level {
                v.push(("A", "archive"));
            }
            v.push(("v", "show/hide archived"));
            v.push(("/", "filter"));
            v
        }
        Some(Node::ReposHeader(_)) | None => vec![],
    };
    if task.filtered
        && matches!(
            node,
            Some(Node::TasksHeader(_) | Node::DayGroup(..) | Node::Task(..))
        )
    {
        keys.push(("Esc", "clear filter"));
    }
    keys.extend([("P", "projects"), ("?", "help"), ("q", "quit")]);
    keys
}

struct Stats {
    running: usize,
    agents: usize,
    todo: usize,
    doing: usize,
    /// Review + Merge.
    review: usize,
}

fn stats(ts: &[Task], running: usize, agents: usize) -> Stats {
    let mut s = Stats {
        running,
        agents,
        todo: 0,
        doing: 0,
        review: 0,
    };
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
        State::Invalid => Style::new().fg(state_color(s, false)),
        State::Stopped => Style::new().fg(state_color(s, false)),
        State::Idle => Style::new().fg(state_color(s, false)),
        State::Done => Style::new().fg(state_color(s, false)),
        State::Working => Style::new().fg(state_color(s, false)).bold(),
        State::Blocked => Style::new().fg(state_color(s, false)).bold(),
    }
}

fn mark(s: State, frame: u64) -> Span<'static> {
    let m = match s {
        State::Invalid => "✗",
        State::Stopped => "○",
        State::Idle => "○",
        State::Done => "✓",
        State::Working => theme::spinner(frame),
        State::Blocked => "!",
    };
    Span::styled(m, style(s))
}

#[cfg(test)]
mod tests {
    /// `Cell::default()` has `column_span: 0` in ratatui 0.30 and is skipped, shifting the cells
    /// left (the mark and indent fell into the 1-wide first column). Task rows must keep their columns.
    #[test]
    fn mem_label_megs_and_gigs() {
        assert_eq!(mem_label(300 * 1024), "300M");
        assert_eq!(mem_label(1536 * 1024), "1.5G");
    }

    #[test]
    fn task_row_keeps_its_columns() {
        let mut app = crate::app::App::blank(
            "/nonexistent".into(),
            Default::default(),
            "/nonexistent/t.json".into(),
        );
        tasks::add(&mut app.tasks, "p", "Parent", "", None).unwrap();
        tasks::add(&mut app.tasks, "p", "Sub", "", Some(1)).unwrap();
        let widths = [1, 28, 0, 8, 6, 9, 12].map(|w| match w {
            0 => Constraint::Fill(1),
            w => Constraint::Length(w),
        });
        let rows: Vec<Row> = app.tasks.iter().map(|t| task_row(&app, t)).collect();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 2)).unwrap();
        term.draw(|f| f.render_widget(Table::new(rows, widths), f.area()))
            .unwrap();
        let b = term.backend().buffer();
        let line = |y| (0..100).map(|x| b[(x, y)].symbol()).collect::<String>();
        // col 2 starts at x=2 (1 + spacing), col 3 at x=31.
        assert!(line(0).starts_with("      [ ]"), "{:?}", line(0));
        assert!(line(1).starts_with("        [ ]"), "{:?}", line(1));
        let title: String = line(0).chars().skip(31).take(8).collect();
        assert_eq!(title, "▾ Parent", "{:?}", line(0));
    }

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

    use super::*;

    #[test]
    fn tmux_help_line_depends_on_mode() {
        use prefs::OpenMode::*;
        assert!(tmux_help(Popup).contains("closes the popup"));
        assert!(tmux_help(Window).contains("switch windows"));
        assert!(tmux_help(Pane).contains("moves focus"));
        assert!(tmux_help(Side).contains("←/→"));
    }

    fn has(keys: &[(&str, &str)], k: &str) -> bool {
        keys.iter().any(|(key, _)| *key == k)
    }

    #[test]
    fn footer_shows_only_relevant_keys() {
        let task = footer_keys(Some(Node::Task(0, 1)), TaskInfo::default());
        assert!(has(&task, "g") && has(&task, "Space"));
        assert!(
            !task.iter().any(|(_, d)| d.contains("agent")),
            "no agent keys on a task"
        );
        assert!(!has(&task, "h/l"), "no collapse on a leaf task");
        assert!(!has(&task, "A"), "an open task cannot be archived");
        let t = |done, archived, top_level| {
            footer_keys(
                Some(Node::Task(0, 1)),
                TaskInfo {
                    has_children: false,
                    done,
                    review: false,
                    has_result: false,
                    worktree: false,
                    archived,
                    top_level,
                    filtered: false,
                    stopped_instance: false,
                },
            )
        };
        let a = |k: &[(&str, &'static str)]| k.iter().find(|(k, _)| *k == "A").map(|(_, d)| *d);
        assert_eq!(a(&t(true, false, true)), Some("archive"));
        assert_eq!(a(&t(true, true, true)), Some("unarchive"));
        assert_eq!(a(&t(true, false, false)), None, "subtasks are not archived");
        // Review: approve / send back / view; done: send back; open: plain done/undone.
        let info = |review, done, has_result| {
            footer_keys(
                Some(Node::Task(0, 1)),
                TaskInfo {
                    review,
                    done,
                    has_result,
                    top_level: true,
                    ..Default::default()
                },
            )
        };
        let space =
            |k: &[(&str, &'static str)]| k.iter().find(|(k, _)| *k == "Space").map(|(_, d)| *d);
        let r = info(true, false, true);
        assert_eq!(space(&r), Some("approve"));
        assert!(has(&r, "b") && has(&r, "o"));
        let d = info(false, true, false);
        assert_eq!(space(&d), Some("done/undone"));
        assert!(has(&d, "b") && !has(&d, "o"));
        let o = info(false, false, false);
        assert!(!has(&o, "b") && !has(&o, "o") && space(&o) == Some("done/undone"));
        assert!(has(&info(false, false, true), "o"));
        let wt = |worktree, done| {
            footer_keys(
                Some(Node::Task(0, 1)),
                TaskInfo {
                    worktree,
                    done,
                    top_level: true,
                    ..Default::default()
                },
            )
        };
        assert!(has(&wt(true, false), "w") && !has(&wt(false, false), "w"));
        assert!(!has(&wt(true, true), "w"), "no diff once done");
        let parent = footer_keys(
            Some(Node::Task(0, 1)),
            TaskInfo {
                has_children: true,
                done: true,
                ..Default::default()
            },
        );
        assert!(!has(&parent, "b"), "a parent follows its subtasks");
        let header = footer_keys(Some(Node::TasksHeader(0)), TaskInfo::default());
        assert!(has(&header, "A") && has(&header, "v") && has(&header, "a"));
        assert!(has(
            &footer_keys(
                Some(Node::Task(0, 1)),
                TaskInfo {
                    has_children: true,
                    ..Default::default()
                }
            ),
            "h/l"
        ));

        // Planning keys only on a top-level task.
        let plan = |top_level| {
            footer_keys(
                Some(Node::Task(0, 1)),
                TaskInfo {
                    top_level,
                    ..Default::default()
                },
            )
        };
        for k in ["t", "m", "</>", "p"] {
            assert!(has(&plan(true), k) && !has(&plan(false), k), "{k}");
        }
        let group = footer_keys(
            Some(Node::DayGroup(0, DayGroup::NoDate)),
            TaskInfo::default(),
        );
        assert!(has(&group, "a") && has(&group, "h/l") && !has(&group, "g") && !has(&group, "t"));
        assert!(group.contains(&("a", "new task")));

        // Dependencies (top-level only) and the filter.
        let dep = |top_level, filtered, node| {
            footer_keys(
                Some(node),
                TaskInfo {
                    top_level,
                    filtered,
                    ..Default::default()
                },
            )
        };
        let task = Node::Task(0, 1);
        assert!(has(&dep(true, false, task), "D") && !has(&dep(false, false, task), "D"));
        for n in [
            task,
            Node::TasksHeader(0),
            Node::DayGroup(0, DayGroup::NoDate),
        ] {
            assert!(has(&dep(true, false, n), "/") && !has(&dep(true, false, n), "Esc"));
            assert!(has(&dep(true, true, n), "/") && has(&dep(true, true, n), "Esc"));
        }
        assert!(!has(&dep(true, true, Node::Repo(0, 0)), "Esc"));

        let repo = footer_keys(Some(Node::Repo(0, 0)), TaskInfo::default());
        assert!(has(&repo, "a") && !has(&repo, "g") && !has(&repo, "s"));

        let agent = footer_keys(Some(Node::Agent(0, 0, 0)), TaskInfo::default());
        assert!(has(&agent, "s") && has(&agent, "x") && !has(&agent, "g"));
        assert!(has(&agent, "F"), "fresh start on an agent");
        let d_label = |node, stopped| {
            let k = footer_keys(
                Some(node),
                TaskInfo {
                    stopped_instance: stopped,
                    ..TaskInfo::default()
                },
            );
            assert!(has(&k, "F"), "fresh start on an instance");
            k.iter().find(|(k, _)| *k == "d").map(|(_, d)| *d)
        };
        assert_eq!(d_label(Node::Instance(0, 0, 0, 2), false), Some("stop"));
        assert_eq!(d_label(Node::Instance(0, 0, 0, 2), true), Some("forget"));
        assert_eq!(
            d_label(Node::ProjectInstance(0, 0, 2), true),
            Some("forget")
        );
        assert!(!has(
            &footer_keys(Some(Node::Repo(0, 0)), TaskInfo::default()),
            "F"
        ));

        for n in [None, Some(Node::Task(0, 1)), Some(Node::Repo(0, 0))] {
            let k = footer_keys(n, TaskInfo::default());
            assert!(has(&k, "?") && has(&k, "q"), "global keys always shown");
        }
    }

    #[test]
    fn stopped_state_shows_resume_only_when_resumable() {
        assert_eq!(state_text(State::Stopped, true), "resume");
        assert_eq!(state_text(State::Stopped, false), "stopped");
        for st in [
            State::Invalid,
            State::Idle,
            State::Done,
            State::Working,
            State::Blocked,
        ] {
            assert_eq!(state_text(st, true), st.label());
        }
        assert_eq!(
            state_style(State::Stopped, true),
            Style::new().fg(theme::pal().accent).dim()
        );
        assert_eq!(state_style(State::Stopped, false), style(State::Stopped));
        assert_eq!(state_style(State::Working, true), style(State::Working));
    }
}
