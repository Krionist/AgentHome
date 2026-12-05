//! A TUI állapota és billentyűkezelése.

use crate::config::{Agent, Config, types_path};
use crate::{editor, launch, tmux};
use anyhow::{Result, anyhow};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(2);

/// A fa egy látható sora (indexek a konfigba).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Node {
    Project(usize),
    Repo(usize, usize),
    Agent(usize, usize, usize),
    /// Az agent további (2., 3., …) futó példánya.
    Instance(usize, usize, usize, u32),
}

/// Az „új agent” popup állapota: először típus, utána név.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Type,
    Name,
    Prompt,
}

pub struct Create {
    pub repo: String,
    pub types: Vec<String>,
    pub sel: usize,
    pub step: Step,
    pub name: String,
    /// Első prompt; üres = nincs.
    pub prompt: String,
}

pub struct App {
    pub config_path: PathBuf,
    pub config: Option<Config>,
    pub load_error: Option<String>,
    pub selected: usize,
    pub running: HashSet<String>,
    pub message: Option<(String, bool)>, // (szöveg, hiba-e)
    /// A leállítandó példány azonosítója (`p/r/dev` vagy `p/r/dev~2`), megerősítésre vár.
    pub confirm_stop: Option<String>,
    /// Az új agent popupja, ha nyitva van.
    pub creating: Option<Create>,
    /// A törlendő agent azonosítója, megerősítésre vár.
    pub confirm_delete: Option<String>,
    /// Becsukott projektek (név) és repók (`projekt/repo`).
    pub collapsed: HashSet<String>,
    pub quit: bool,
    /// Ha be kell lépni egy tmux sessionbe (tmuxon kívül a fő ciklus kezeli).
    pub pending_attach: Option<String>,
    /// Az oldalsó nézet panelje (tmuxon belül), ha nyitva van.
    viewer: Option<String>,
    last_refresh: Instant,
}

impl App {
    pub fn new(config_path: PathBuf) -> App {
        let mut app = App {
            config_path,
            config: None,
            load_error: None,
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
        };
        app.reload();
        app.refresh();
        app
    }

    /// A fa látható sorai (a becsukott ágak gyerekei nélkül).
    pub fn rows(&self) -> Vec<Node> {
        let mut v = Vec::new();
        let Some(c) = &self.config else { return v };
        for (pi, p) in c.projects.iter().enumerate() {
            v.push(Node::Project(pi));
            if self.collapsed.contains(&p.name) {
                continue;
            }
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
        }
        v
    }

    pub fn selected_node(&self) -> Option<Node> {
        self.rows().get(self.selected).copied()
    }

    /// A kijelölt agent és példány (az agent sora az 1. példány).
    pub fn selected_instance(&self) -> Option<(&Agent, u32)> {
        let c = self.config.as_ref()?;
        match self.selected_node()? {
            Node::Agent(pi, ri, ai) => Some((&c.projects[pi].repos[ri].agents[ai], 1)),
            Node::Instance(pi, ri, ai, n) => Some((&c.projects[pi].repos[ri].agents[ai], n)),
            _ => None,
        }
    }

    /// A becsukás kulcsa (projekt/repó sorhoz).
    fn group_key(&self, n: Node) -> Option<String> {
        let c = self.config.as_ref()?;
        match n {
            Node::Project(pi) => Some(c.projects[pi].name.clone()),
            Node::Repo(pi, ri) => Some(c.projects[pi].repos[ri].id.clone()),
            Node::Agent(..) | Node::Instance(..) => None,
        }
    }

    fn select(&mut self, n: Node) {
        if let Some(i) = self.rows().iter().position(|&r| r == n) {
            self.selected = i;
        }
    }

    // ponytail: rajzolásonként olvassa az állapotfájlt; sok agentnél a refresh()-be kerülhet cache-be.
    pub fn state(&self, agent: &Agent, n: u32) -> launch::State {
        match &self.config {
            Some(c) => launch::State::of(c, agent, n, &self.running),
            None => launch::State::Stopped,
        }
    }

    /// Az agent összes példányának (1. + további) állapota.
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
        match Config::load(&self.config_path) {
            Ok(c) => {
                let bad = c.projects.iter().filter(|p| p.error.is_some()).count()
                    + c.projects
                        .iter()
                        .flat_map(|p| &p.repos)
                        .filter(|r| r.error.is_some())
                        .count()
                    + c.agents().filter(|a| !a.is_valid()).count();
                self.message = Some(if bad > 0 {
                    (
                        format!("Konfig betöltve, {bad} hibás elem (lásd a részleteknél)"),
                        true,
                    )
                } else {
                    (
                        format!("Konfig betöltve: {} agent", c.agents().count()),
                        false,
                    )
                });
                self.config = Some(c);
                self.load_error = None;
            }
            Err(e) => {
                self.config = None;
                self.load_error = Some(format!("{e:#}"));
            }
        }
        self.selected = self.selected.min(self.rows().len().saturating_sub(1));
    }

    /// Megmutatja a sessiont az oldalsó nézetben (ha nincs, megnyitja). `focus`: oda kerül a fókusz.
    pub fn show(&mut self, session: &str, focus: bool) -> Result<()> {
        let viewer = match self.viewer.take().filter(|p| tmux::pane_alive(p)) {
            Some(p) => {
                tmux::viewer_switch(&p, session)?;
                p
            }
            None => {
                let own = tmux::own_pane().ok_or_else(|| anyhow::anyhow!("nincs TMUX_PANE"))?;
                tmux::open_viewer(&own, session)?
            }
        };
        if focus {
            tmux::select_pane(&viewer)?;
        }
        self.viewer = Some(viewer);
        Ok(())
    }

    /// Ha nyitva van az oldalsó nézet, a kijelölt futó agentre vált (fókusz nélkül).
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

    pub fn refresh(&mut self) {
        self.running = tmux::sessions();
        self.last_refresh = Instant::now();
        // Eltűnt példánysor után a kijelölés ne mutasson a lista végén túlra.
        self.selected = self.selected.min(self.rows().len().saturating_sub(1));
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }

    /// Kijelöli az azonosítójú agent sorát (ha látszik).
    fn select_id(&mut self, id: &str) {
        if let Some(i) = self
            .rows()
            .iter()
            .position(|&r| self.node_instance_id(r).as_deref() == Some(id))
        {
            self.selected = i;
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
                        &c.repo,
                        &c.types[c.sel],
                        Some(c.name.trim()),
                        Some(&c.prompt),
                    ),
                    None => Err(anyhow!("nincs betöltött konfig")),
                };
                match r {
                    Ok(id) => {
                        self.reload();
                        self.refresh();
                        self.select_id(&id);
                        // Létrehozás után azonnal indul és megnyílik (mint az Enter).
                        let r = self.with_instance(&id, |cfg, a, n| {
                            launch::start(cfg, a, n)?;
                            Ok(cfg.instance_session(a, n))
                        });
                        match r {
                            Ok(s) => {
                                self.info(format!("'{id}' létrehozva és elindítva"));
                                self.pending_attach = Some(s);
                                self.refresh();
                            }
                            Err(e) => {
                                self.message =
                                    Some((format!("'{id}' létrehozva, de nem indult: {e:#}"), true))
                            }
                        }
                    }
                    Err(e) => {
                        // A popup nyitva marad (a névhez visszalépve), hogy ki lehessen javítani.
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

    /// Egy eseményre vár (legfeljebb 250 ms), és feldolgozza.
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

    fn on_key(&mut self, k: KeyEvent) {
        if let Some(c) = self.creating.take() {
            self.on_create_key(c, k);
            return;
        }
        if let Some(id) = self.confirm_delete.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, _| {
                    launch::stop_all(c, a)?;
                    c.remove_agent(&id).map(|_| format!("'{id}' törölve"))
                });
                self.reload();
                self.report(r);
            } else {
                self.info("Törlés megszakítva");
            }
            return;
        }
        if let Some(id) = self.confirm_stop.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, n| {
                    launch::stop(c, a, n).map(|_| format!("'{id}' leállítva"))
                });
                self.report(r);
            } else {
                self.info("Leállítás megszakítva");
            }
            return;
        }
        let n = self.rows().len();
        let node = self.selected_node();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                self.selected = (self.selected + 1) % n;
                self.follow();
            }
            KeyCode::Char('k') | KeyCode::Up if n > 0 => {
                self.selected = (self.selected + n - 1) % n;
                self.follow();
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some(k) = node.and_then(|n| self.group_key(n)) {
                    self.collapsed.remove(&k);
                }
            }
            KeyCode::Char('h') | KeyCode::Left => match node {
                Some(Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)) => {
                    let parent = Node::Repo(pi, ri);
                    self.collapsed.extend(self.group_key(parent));
                    self.select(parent);
                }
                Some(n) => self.collapsed.extend(self.group_key(n)),
                None => {}
            },
            KeyCode::Enter if !matches!(node, Some(Node::Agent(..) | Node::Instance(..))) => {
                if let Some(k) = node.and_then(|n| self.group_key(n))
                    && !self.collapsed.remove(&k)
                {
                    self.collapsed.insert(k);
                }
            }
            KeyCode::Char('R') => {
                self.reload();
                self.refresh();
            }
            KeyCode::Char('s') => {
                let r = self.with_selected(|c, a, n| {
                    launch::start(c, a, n).map(|s| {
                        format!("'{}' elindítva ({s}), Enter: csatlakozás", a.instance_id(n))
                    })
                });
                self.report(r);
            }
            KeyCode::Char('n') => {
                // Új példány a kijelölt agentből; kijelöli és megnyitja.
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
                        self.info(format!("'{id}' elindítva"));
                        self.pending_attach = Some(s);
                    }
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('x') => {
                if let Some((a, n)) = self.selected_instance() {
                    let id = a.instance_id(n);
                    if self.is_running(a, n) {
                        self.message = Some((format!("Leállítod '{id}'-t? (y/n)"), true));
                        self.confirm_stop = Some(id);
                    } else {
                        self.info(format!("'{id}' nem fut"));
                    }
                }
            }
            KeyCode::Char('r') => {
                let Some(id) = self.selected_instance().map(|(a, n)| a.instance_id(n)) else {
                    self.message = Some(("Válassz ki egy agentet".into(), true));
                    return;
                };
                self.reload();
                let r = self.with_instance(&id, |c, a, n| {
                    if tmux::has_session(&c.instance_session(a, n)) {
                        launch::stop(c, a, n)?;
                    }
                    launch::start(c, a, n).map(|_| format!("'{id}' újraindítva"))
                });
                self.report(r);
            }
            KeyCode::Enter => {
                // Ha nem fut, elindítja, majd csatlakozik.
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
            KeyCode::Char('e') => {
                let r = self.with_selected(|c, a, _| editor::open(c, a));
                match r {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor elindítva"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('a') => {
                let (
                    Some(c),
                    Some(Node::Repo(pi, ri) | Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)),
                ) = (&self.config, node)
                else {
                    self.message = Some(("Válassz ki egy repót".into(), true));
                    return;
                };
                let r = &c.projects[pi].repos[ri];
                if r.error.is_some() || c.types.is_empty() {
                    self.message = Some((
                        "A repó hibás, vagy nincs típus az agents.toml-ban".into(),
                        true,
                    ));
                    return;
                }
                self.creating = Some(Create {
                    repo: r.id.clone(),
                    types: c.types.iter().map(|t| t.name.clone()).collect(),
                    sel: 0,
                    step: Step::Type,
                    name: String::new(),
                    prompt: String::new(),
                });
            }
            KeyCode::Char('d') => match (node, self.selected_instance()) {
                (Some(Node::Agent(..)), Some((a, _))) => {
                    let id = a.id.clone();
                    self.message = Some((format!("Törlöd '{id}'-t (és leállítod)? (y/n)"), true));
                    self.confirm_delete = Some(id);
                }
                _ => {
                    self.message = Some((
                        "Válassz ki egy agentet (példány nem törölhető)".into(),
                        true,
                    ))
                }
            },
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
                    Ok(None) => self.info("Editor elindítva (mentés után: R)"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
    }

    /// Egy agent/példány sor azonosítója (`p/r/dev`, `p/r/dev~2`).
    fn node_instance_id(&self, node: Node) -> Option<String> {
        let c = self.config.as_ref()?;
        match node {
            Node::Agent(pi, ri, ai) => Some(c.projects[pi].repos[ri].agents[ai].instance_id(1)),
            Node::Instance(pi, ri, ai, n) => {
                Some(c.projects[pi].repos[ri].agents[ai].instance_id(n))
            }
            _ => None,
        }
    }

    fn with_selected<T>(&self, f: impl FnOnce(&Config, &Agent, u32) -> Result<T>) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("nincs betöltött konfig"))?;
        let (a, n) = self
            .selected_instance()
            .ok_or_else(|| anyhow::anyhow!("válassz ki egy agentet"))?;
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
            .ok_or_else(|| anyhow::anyhow!("nincs betöltött konfig"))?;
        let (a, n) = c.instance(id)?;
        f(c, a, n)
    }
}
