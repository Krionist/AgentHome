//! TUI state and key handling.

use crate::config::{self, Agent, Config, types_path};
use crate::prefs::{self, Prefs};
use crate::{editor, launch, tmux};
use anyhow::{Result, anyhow};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

const REFRESH: Duration = Duration::from_secs(2);

/// A visible row of the tree (indexes into the config).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Node {
    /// The project row (first in the tab); its agents are the project-level ones.
    Project(usize),
    /// The non-interactive `Repos` section header (after the project-level agents).
    ReposHeader(usize),
    /// Project-level agent (no repo).
    ProjectAgent(usize, usize),
    /// Additional running instance of a project-level agent.
    ProjectInstance(usize, usize, u32),
    Repo(usize, usize),
    Agent(usize, usize, usize),
    /// An additional (2nd, 3rd, …) running instance of the agent.
    Instance(usize, usize, usize, u32),
}

impl Node {
    /// Section headers other than the project row cannot be selected.
    fn selectable(self) -> bool {
        !matches!(self, Node::ReposHeader(_))
    }
}

/// Next selectable row from `from` in direction `dir` (+1/-1), wrapping around.
/// Returns `from` if no other row is selectable.
fn next_selectable(rows: &[Node], from: usize, dir: i32) -> usize {
    let n = rows.len();
    let mut i = from;
    for _ in 0..n {
        i = if dir >= 0 {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        if rows[i].selectable() {
            return i;
        }
    }
    from
}

/// State of the "new agent" popup: type first, then name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Type,
    Name,
    Prompt,
}

pub struct Create {
    /// `project` or `project/repo`.
    pub scope: String,
    pub types: Vec<String>,
    pub sel: usize,
    pub step: Step,
    pub name: String,
    /// First prompt; empty = none.
    pub prompt: String,
}

/// State of the settings popup.
pub struct SettingsMenu {
    /// 0 = config file, 1 = Headroom, 2 = editor command.
    pub sel: usize,
    /// Text being typed for the config file or editor row.
    pub editing: Option<String>,
}

pub struct App {
    pub prefs: Prefs,
    /// The settings popup, if open.
    pub settings: Option<SettingsMenu>,
    /// The `?` key help popup is open.
    pub help: bool,
    pub config_path: PathBuf,
    pub config: Option<Config>,
    pub load_error: Option<String>,
    /// Index of the selected project tab.
    pub tab: usize,
    pub selected: usize,
    pub running: HashSet<String>,
    pub message: Option<(String, bool)>, // (text, is_error)
    /// Id of the instance to stop (`p/r/dev` or `p/r/dev~2`), awaiting confirmation.
    pub confirm_stop: Option<String>,
    /// The new-agent popup, if open.
    pub creating: Option<Create>,
    /// Id of the agent to delete, awaiting confirmation.
    pub confirm_delete: Option<String>,
    /// Collapsed repos (`project/repo`).
    pub collapsed: HashSet<String>,
    pub quit: bool,
    /// Set when a tmux session must be entered (outside tmux the main loop handles it).
    pub pending_attach: Option<String>,
    /// The bottom view pane (inside tmux), if open.
    viewer: Option<String>,
    last_refresh: Instant,
    /// Modification time of `agents.json` at the last load (None: missing file).
    state_mtime: Option<SystemTime>,
}

fn state_mtime() -> Option<SystemTime> {
    std::fs::metadata(config::state_dir().join("agents.json"))
        .and_then(|m| m.modified())
        .ok()
}

impl App {
    pub fn new(config_path: PathBuf, prefs: Prefs, warning: Option<String>) -> App {
        let mut app = App {
            prefs,
            settings: None,
            help: false,
            config_path,
            config: None,
            load_error: None,
            tab: 0,
            selected: 0,
            running: HashSet::new(),
            message: None,
            confirm_stop: None,
            creating: None,
            confirm_delete: None,
            collapsed: HashSet::new(),
            quit: false,
            pending_attach: None,
            viewer: None,
            last_refresh: Instant::now(),
            state_mtime: None,
        };
        app.reload();
        app.refresh();
        if let Some(w) = warning {
            app.message = Some((format!("{w} (using default preferences)"), true));
        }
        app
    }

    /// Visible rows of the selected project's tree (without children of collapsed repos).
    pub fn rows(&self) -> Vec<Node> {
        let mut v = Vec::new();
        let Some(c) = &self.config else { return v };
        let pi = self.tab;
        let Some(p) = c.projects.get(pi) else {
            return v;
        };
        v.push(Node::Project(pi));
        for (ai, a) in p.agents.iter().enumerate() {
            v.push(Node::ProjectAgent(pi, ai));
            v.extend(
                launch::extra_instances(c, a, &self.running)
                    .into_iter()
                    .map(|n| Node::ProjectInstance(pi, ai, n)),
            );
        }
        v.push(Node::ReposHeader(pi));
        for (ri, r) in p.repos.iter().enumerate() {
            v.push(Node::Repo(pi, ri));
            if self.collapsed.contains(&r.id) {
                continue;
            }
            for (ai, a) in r.agents.iter().enumerate() {
                v.push(Node::Agent(pi, ri, ai));
                v.extend(
                    launch::extra_instances(c, a, &self.running)
                        .into_iter()
                        .map(|n| Node::Instance(pi, ri, ai, n)),
                );
            }
        }
        v
    }

    pub fn selected_node(&self) -> Option<Node> {
        self.rows().get(self.selected).copied()
    }

    /// The selected agent and instance (the agent's row is instance 1).
    pub fn selected_instance(&self) -> Option<(&Agent, u32)> {
        let c = self.config.as_ref()?;
        Self::node_instance(c, self.selected_node()?)
    }

    /// The agent and instance of an agent/instance row (of either level).
    fn node_instance(c: &Config, node: Node) -> Option<(&Agent, u32)> {
        match node {
            Node::ProjectAgent(pi, ai) => Some((&c.projects[pi].agents[ai], 1)),
            Node::ProjectInstance(pi, ai, n) => Some((&c.projects[pi].agents[ai], n)),
            Node::Agent(pi, ri, ai) => Some((&c.projects[pi].repos[ri].agents[ai], 1)),
            Node::Instance(pi, ri, ai, n) => Some((&c.projects[pi].repos[ri].agents[ai], n)),
            Node::Project(_) | Node::ReposHeader(_) | Node::Repo(..) => None,
        }
    }

    /// The collapse key (for a repo row).
    fn group_key(&self, n: Node) -> Option<String> {
        let c = self.config.as_ref()?;
        match n {
            Node::Repo(pi, ri) => Some(c.projects[pi].repos[ri].id.clone()),
            _ => None,
        }
    }

    /// Keeps `selected` in range and off non-selectable rows.
    fn clamp_selected(&mut self) {
        let rows = self.rows();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        if rows.get(self.selected).is_some_and(|n| !n.selectable()) {
            self.selected = next_selectable(&rows, self.selected, 1);
        }
    }

    fn select(&mut self, n: Node) {
        if let Some(i) = self.rows().iter().position(|&r| r == n) {
            self.selected = i;
        }
    }

    // ponytail: reads the status file on every draw; with many agents it could be cached in refresh().
    pub fn state(&self, agent: &Agent, n: u32) -> launch::State {
        match &self.config {
            Some(c) => launch::State::of(c, agent, n, &self.running),
            None => launch::State::Stopped,
        }
    }

    /// State of all instances of the agent (1st + additional).
    pub fn states(&self, agent: &Agent) -> Vec<launch::State> {
        let extra = match &self.config {
            Some(c) => launch::extra_instances(c, agent, &self.running),
            None => Vec::new(),
        };
        std::iter::once(1)
            .chain(extra)
            .map(|n| self.state(agent, n))
            .collect()
    }

    fn is_running(&self, agent: &Agent, n: u32) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| self.running.contains(&c.instance_session(agent, n)))
    }

    pub fn reload(&mut self) {
        // Read before loading: a write in between triggers one more reload instead of being missed.
        self.state_mtime = state_mtime();
        match Config::load(&self.config_path) {
            Ok(mut c) => {
                let warn = self.prefs.apply(&mut c);
                let bad = c.projects.iter().filter(|p| p.error.is_some()).count()
                    + c.projects
                        .iter()
                        .flat_map(|p| &p.repos)
                        .filter(|r| r.error.is_some())
                        .count()
                    + c.agents().filter(|a| !a.is_valid()).count();
                self.message = Some(if bad > 0 {
                    (
                        format!("Config loaded, {bad} invalid item(s) (see details)"),
                        true,
                    )
                } else {
                    (
                        format!("Config loaded: {} agent(s)", c.agents().count()),
                        false,
                    )
                });
                if let Some(w) = warn {
                    self.message = Some((w.into(), true));
                }
                self.config = Some(c);
                self.load_error = None;
            }
            Err(e) => {
                self.config = None;
                self.load_error = Some(format!("{e:#}"));
            }
        }
        let np = self.config.as_ref().map_or(0, |c| c.projects.len());
        self.tab = self.tab.min(np.saturating_sub(1));
        self.clamp_selected();
    }

    /// Shows the session in the bottom view (opens it if missing). `focus`: focus moves there.
    pub fn show(&mut self, session: &str, focus: bool) -> Result<()> {
        let viewer = match self.viewer.take().filter(|p| tmux::pane_alive(p)) {
            Some(p) => {
                tmux::viewer_switch(&p, session)?;
                p
            }
            None => {
                let own = tmux::own_pane().ok_or_else(|| anyhow::anyhow!("TMUX_PANE not set"))?;
                tmux::open_viewer(&own, session)?
            }
        };
        if focus {
            tmux::select_pane(&viewer)?;
        }
        self.viewer = Some(viewer);
        Ok(())
    }

    /// If the bottom view is open, switches to the selected running agent (without focus).
    fn follow(&mut self) {
        if self.viewer.is_none() {
            return;
        }
        let Some(s) = self
            .selected_instance()
            .filter(|&(a, n)| self.is_running(a, n))
            .and_then(|(a, n)| Some(self.config.as_ref()?.instance_session(a, n)))
        else {
            return;
        };
        if let Err(e) = self.show(&s, false) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// True while the bottom agent pane is open; the UI shrinks to give it room.
    pub fn viewer_open(&self) -> bool {
        self.viewer.is_some()
    }

    pub fn refresh(&mut self) {
        // agents.json changed outside (CLI, MCP): reload quietly, keeping tab and selection valid.
        if state_mtime() != self.state_mtime {
            let prev = self.message.take();
            self.reload();
            self.message = match &self.load_error {
                None => Some(("agents.json changed, reloaded".into(), false)),
                Some(_) => prev,
            };
        }
        self.running = tmux::sessions();
        self.last_refresh = Instant::now();
        // The bottom pane may have been closed (e.g. the agent stopped); forget it.
        if self.viewer.as_ref().is_some_and(|p| !tmux::pane_alive(p)) {
            self.viewer = None;
        }
        // After an instance row disappears, the selection must not point past the end of the list.
        self.clamp_selected();
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }

    /// Selects the row of the agent with this id (if visible).
    fn select_id(&mut self, id: &str) {
        if let Some(i) = self
            .rows()
            .iter()
            .position(|&r| self.node_instance_id(r).as_deref() == Some(id))
        {
            self.selected = i;
        }
    }

    /// Editor for the selected project or repo (global editor setting).
    fn open_editor(&mut self) {
        let r = match (&self.config, self.selected_node()) {
            (Some(c), Some(Node::Repo(pi, ri))) => editor::open_repo(c, &c.projects[pi].repos[ri]),
            (Some(c), Some(Node::Project(pi))) => editor::open_project(c, &c.projects[pi]),
            _ => return,
        };
        match r {
            Ok(Some(s)) => {
                self.pending_attach = Some(s);
                self.refresh();
            }
            Ok(None) => self.info("Editor started"),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    fn on_create_key(&mut self, mut c: Create, k: KeyEvent) {
        let len = c.types.len();
        match (c.step, k.code) {
            (_, KeyCode::Esc) => return,
            (Step::Type, KeyCode::Char('j') | KeyCode::Down) => c.sel = (c.sel + 1) % len,
            (Step::Type, KeyCode::Char('k') | KeyCode::Up) => c.sel = (c.sel + len - 1) % len,
            (Step::Type, KeyCode::Enter) => {
                c.name = c.types[c.sel].clone();
                c.step = Step::Name;
            }
            (Step::Name, KeyCode::Enter) => c.step = Step::Prompt,
            (Step::Name, KeyCode::Char(ch)) => c.name.push(ch),
            (Step::Name, KeyCode::Backspace) => {
                c.name.pop();
            }
            (Step::Prompt, KeyCode::Char(ch)) => c.prompt.push(ch),
            (Step::Prompt, KeyCode::Backspace) => {
                c.prompt.pop();
            }
            (Step::Prompt, KeyCode::Enter) => {
                let r = match &self.config {
                    Some(cfg) => cfg.add_agent(
                        &c.scope,
                        &c.types[c.sel],
                        Some(c.name.trim()),
                        Some(&c.prompt),
                    ),
                    None => Err(anyhow!("no config loaded")),
                };
                match r {
                    Ok(id) => {
                        self.reload();
                        self.refresh();
                        self.select_id(&id);
                        // After creation it starts and opens immediately (like Enter).
                        let r = self.with_instance(&id, |cfg, a, n| {
                            launch::start(cfg, a, n)?;
                            Ok(cfg.instance_session(a, n))
                        });
                        match r {
                            Ok(s) => {
                                self.info(format!("'{id}' created and started"));
                                self.pending_attach = Some(s);
                                self.refresh();
                            }
                            Err(e) => {
                                self.message = Some((
                                    format!("'{id}' created, but failed to start: {e:#}"),
                                    true,
                                ))
                            }
                        }
                    }
                    Err(e) => {
                        // The popup stays open (stepping back to the name) so it can be fixed.
                        self.message = Some((format!("{e:#}"), true));
                        c.step = Step::Name;
                        self.creating = Some(c);
                    }
                }
                return;
            }
            _ => {}
        }
        self.creating = Some(c);
    }

    fn report(&mut self, r: Result<String>) {
        self.message = Some(match r {
            Ok(m) => (m, false),
            Err(e) => (format!("{e:#}"), true),
        });
        self.refresh();
    }

    /// Waits for an event (up to 250 ms) and handles it.
    pub fn tick(&mut self) -> Result<()> {
        if event::poll(Duration::from_millis(250))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            self.on_key(k);
        }
        if self.last_refresh.elapsed() >= REFRESH {
            self.refresh();
        }
        Ok(())
    }

    fn on_settings_key(&mut self, mut s: SettingsMenu, k: KeyEvent) {
        if let Some(mut text) = s.editing.take() {
            match k.code {
                KeyCode::Esc => {}
                KeyCode::Char(ch) => {
                    text.push(ch);
                    s.editing = Some(text);
                }
                KeyCode::Backspace => {
                    text.pop();
                    s.editing = Some(text);
                }
                KeyCode::Enter => {
                    let r = if s.sel == 2 {
                        self.set_editor(text.trim())
                    } else {
                        self.set_config_path(text.trim())
                    };
                    if let Err(e) = r {
                        self.message = Some((format!("{e:#}"), true));
                        s.editing = Some(text);
                    }
                }
                _ => s.editing = Some(text),
            }
            self.settings = Some(s);
            return;
        }
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Char('j' | 'k') | KeyCode::Down | KeyCode::Up => {
                s.sel = if matches!(k.code, KeyCode::Char('j') | KeyCode::Down) {
                    (s.sel + 1) % 3
                } else {
                    (s.sel + 2) % 3
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel != 1 => {
                if k.code == KeyCode::Enter {
                    s.editing = Some(if s.sel == 2 {
                        self.prefs.editor.clone().unwrap_or_default()
                    } else {
                        self.prefs
                            .config_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    });
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if !prefs::headroom_installed() {
                    self.message = Some(("headroom is not installed".into(), true));
                } else {
                    self.prefs.headroom = !self.prefs.headroom;
                    match self.prefs.save() {
                        Ok(()) => {
                            self.reload();
                            self.info(format!(
                                "Headroom {}",
                                if self.prefs.headroom { "on" } else { "off" }
                            ));
                        }
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                    }
                }
            }
            _ => {}
        }
        self.settings = Some(s);
    }

    /// Validates and saves the editor command (empty = back to `projects.toml` / `nvim`). Nothing changes on error.
    fn set_editor(&mut self, input: &str) -> Result<()> {
        prefs::validate_editor(input).map_err(anyhow::Error::msg)?;
        let new = (!input.is_empty()).then(|| input.to_string());
        let old = std::mem::replace(&mut self.prefs.editor, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.editor = old;
            return Err(e);
        }
        self.reload();
        self.info("Editor command saved");
        Ok(())
    }

    /// Validates and saves a new config path (empty = back to the default). Nothing changes on error.
    fn set_config_path(&mut self, input: &str) -> Result<()> {
        let (path, saved) = if input.is_empty() {
            (config::default_config_path(), None)
        } else {
            let p = config::expand(input);
            (p.clone(), Some(p))
        };
        Config::load(&path)?;
        let old = std::mem::replace(&mut self.prefs.config_path, saved);
        if let Err(e) = self.prefs.save() {
            self.prefs.config_path = old;
            return Err(e);
        }
        self.config_path = path;
        self.reload();
        self.refresh();
        Ok(())
    }

    fn on_key(&mut self, k: KeyEvent) {
        if let Some(s) = self.settings.take() {
            self.on_settings_key(s, k);
            return;
        }
        if self.help {
            // Any key closes the help.
            self.help = false;
            return;
        }
        if let Some(c) = self.creating.take() {
            self.on_create_key(c, k);
            return;
        }
        if let Some(id) = self.confirm_delete.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, _| {
                    launch::stop_all(c, a)?;
                    c.remove_agent(&id).map(|_| format!("'{id}' deleted"))
                });
                self.reload();
                self.report(r);
            } else {
                self.info("Delete cancelled");
            }
            return;
        }
        if let Some(id) = self.confirm_stop.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, n| {
                    launch::stop(c, a, n).map(|_| format!("'{id}' stopped"))
                });
                self.report(r);
            } else {
                self.info("Stop cancelled");
            }
            return;
        }
        let n = self.rows().len();
        let node = self.selected_node();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                self.selected = next_selectable(&self.rows(), self.selected, 1);
                self.follow();
            }
            KeyCode::Char('k') | KeyCode::Up if n > 0 => {
                self.selected = next_selectable(&self.rows(), self.selected, -1);
                self.follow();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let np = self.config.as_ref().map_or(0, |c| c.projects.len());
                if np > 0 {
                    self.tab = if k.code == KeyCode::Tab {
                        (self.tab + 1) % np
                    } else {
                        (self.tab + np - 1) % np
                    };
                    self.selected = 0;
                    self.clamp_selected();
                    self.follow();
                }
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some(k) = node.and_then(|n| self.group_key(n)) {
                    self.collapsed.remove(&k);
                }
            }
            // Space toggles the repo (on an agent: collapses its repo, like `h`).
            KeyCode::Char(' ') => match node {
                Some(Node::Repo(..)) => {
                    if let Some(k) = node.and_then(|n| self.group_key(n))
                        && !self.collapsed.remove(&k)
                    {
                        self.collapsed.insert(k);
                    }
                }
                Some(Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)) => {
                    let parent = Node::Repo(pi, ri);
                    self.collapsed.extend(self.group_key(parent));
                    self.select(parent);
                }
                // The project is not collapsible; its agents have no collapsible parent.
                Some(
                    Node::Project(_)
                    | Node::ReposHeader(_)
                    | Node::ProjectAgent(..)
                    | Node::ProjectInstance(..),
                )
                | None => {}
            },
            KeyCode::Char('h') | KeyCode::Left => match node {
                Some(Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)) => {
                    let parent = Node::Repo(pi, ri);
                    self.collapsed.extend(self.group_key(parent));
                    self.select(parent);
                }
                Some(n) => self.collapsed.extend(self.group_key(n)),
                None => {}
            },
            // On a project or repo, Enter opens the editor; on an agent it starts/attaches Claude Code (below).
            KeyCode::Enter if matches!(node, Some(Node::Project(_) | Node::Repo(..))) => {
                self.open_editor()
            }
            KeyCode::Char('R') => {
                self.reload();
                self.refresh();
            }
            KeyCode::Char('s') => {
                let r = self.with_selected(|c, a, n| {
                    launch::start(c, a, n)
                        .map(|s| format!("'{}' started ({s}), Enter: attach", a.instance_id(n)))
                });
                self.report(r);
            }
            KeyCode::Char('n') => {
                // New instance of the selected agent; selects and opens it.
                let r = self.with_selected(|c, a, _| {
                    let (n, s) = launch::spawn(c, a)?;
                    Ok((a.instance_id(n), s))
                });
                match r {
                    Ok((id, s)) => {
                        self.refresh();
                        if let Some(i) = self
                            .rows()
                            .iter()
                            .position(|&r| self.node_instance_id(r).as_deref() == Some(id.as_str()))
                        {
                            self.selected = i;
                        }
                        self.info(format!("'{id}' started"));
                        self.pending_attach = Some(s);
                    }
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('x') => {
                if let Some((a, n)) = self.selected_instance() {
                    let id = a.instance_id(n);
                    if self.is_running(a, n) {
                        self.message = Some((format!("Stop '{id}'? (y/n)"), true));
                        self.confirm_stop = Some(id);
                    } else {
                        self.info(format!("'{id}' is not running"));
                    }
                }
            }
            KeyCode::Char('r') => {
                let Some(id) = self.selected_instance().map(|(a, n)| a.instance_id(n)) else {
                    self.message = Some(("Select an agent".into(), true));
                    return;
                };
                self.reload();
                let r = self.with_instance(&id, |c, a, n| {
                    if tmux::has_session(&c.instance_session(a, n)) {
                        launch::stop(c, a, n)?;
                    }
                    launch::start(c, a, n).map(|_| format!("'{id}' restarted"))
                });
                self.report(r);
            }
            KeyCode::Enter if matches!(node, Some(Node::ReposHeader(_))) => {
                self.message = Some(("Select a repo".into(), true));
            }
            KeyCode::Enter => {
                // If not running, starts it, then attaches.
                let r = self.with_selected(|c, a, n| {
                    let s = c.instance_session(a, n);
                    if !tmux::has_session(&s) {
                        launch::start(c, a, n)?;
                    }
                    Ok(s)
                });
                match r {
                    Ok(s) => self.pending_attach = Some(s),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('a') => {
                let (Some(c), Some(node)) = (&self.config, node) else {
                    self.message = Some(("Select a project or repo".into(), true));
                    return;
                };
                // (scope id, error) of the project (project-level agent) or of the repo.
                let (scope, err) = match node {
                    Node::Project(pi)
                    | Node::ProjectAgent(pi, _)
                    | Node::ProjectInstance(pi, ..) => {
                        let p = &c.projects[pi];
                        (p.name.clone(), p.error.is_some())
                    }
                    Node::Repo(pi, ri) | Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..) => {
                        let r = &c.projects[pi].repos[ri];
                        (r.id.clone(), r.error.is_some())
                    }
                    Node::ReposHeader(_) => {
                        self.message = Some(("Select a repo".into(), true));
                        return;
                    }
                };
                if err || c.types.is_empty() {
                    self.message = Some((
                        "The project or repo is invalid, or there are no types in agents.toml"
                            .into(),
                        true,
                    ));
                    return;
                }
                self.creating = Some(Create {
                    scope,
                    types: c.types.iter().map(|t| t.name.clone()).collect(),
                    sel: 0,
                    step: Step::Type,
                    name: String::new(),
                    prompt: String::new(),
                });
            }
            KeyCode::Char('d') => match (node, self.selected_instance()) {
                (Some(Node::Agent(..) | Node::ProjectAgent(..)), Some((a, _))) => {
                    let id = a.id.clone();
                    self.message = Some((format!("Delete '{id}' (and stop it)? (y/n)"), true));
                    self.confirm_delete = Some(id);
                }
                // An instance (`~N`) is not stored: deleting it means stopping it.
                _ => match self.selected_instance().filter(|&(_, n)| n > 1) {
                    Some((a, n)) => {
                        let id = a.instance_id(n);
                        self.message = Some((format!("Stop instance '{id}'? (y/n)"), true));
                        self.confirm_stop = Some(id);
                    }
                    None => self.message = Some(("Select an agent or an instance".into(), true)),
                },
            },
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('S') => {
                self.settings = Some(SettingsMenu {
                    sel: 0,
                    editing: None,
                });
            }
            KeyCode::Char('E') => {
                let settings = self
                    .config
                    .as_ref()
                    .map(|c| c.settings.clone())
                    .unwrap_or_default();
                match editor::open_file(&settings, &types_path(&self.config_path)) {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor started (after saving: R)"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
    }

    /// Id of an agent/instance row (`p/r/dev`, `p/r/dev~2`, `p/dev`).
    fn node_instance_id(&self, node: Node) -> Option<String> {
        let (a, n) = Self::node_instance(self.config.as_ref()?, node)?;
        Some(a.instance_id(n))
    }

    fn with_selected<T>(&self, f: impl FnOnce(&Config, &Agent, u32) -> Result<T>) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no config loaded"))?;
        let (a, n) = self
            .selected_instance()
            .ok_or_else(|| anyhow::anyhow!("select an agent"))?;
        f(c, a, n)
    }

    fn with_instance<T>(
        &self,
        id: &str,
        f: impl FnOnce(&Config, &Agent, u32) -> Result<T>,
    ) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no config loaded"))?;
        let (a, n) = c.instance(id)?;
        f(c, a, n)
    }
}

#[cfg(test)]
mod nav_tests {
    use super::*;

    #[test]
    fn skips_repos_header_and_wraps() {
        let rows = [
            Node::Project(0),
            Node::ProjectAgent(0, 0),
            Node::ReposHeader(0),
            Node::Repo(0, 0),
        ];
        assert_eq!(next_selectable(&rows, 1, 1), 3);
        assert_eq!(next_selectable(&rows, 3, -1), 1);
        assert_eq!(next_selectable(&rows, 3, 1), 0);
        assert_eq!(next_selectable(&rows, 0, -1), 3);
    }

    #[test]
    fn only_headers_does_not_loop() {
        let rows = [Node::ReposHeader(0), Node::ReposHeader(0)];
        assert_eq!(next_selectable(&rows, 0, 1), 0);
        assert_eq!(next_selectable(&[], 0, 1), 0);
    }
}
