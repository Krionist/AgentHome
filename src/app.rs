//! A TUI állapota és billentyűkezelése.

use crate::config::{Agent, Config};
use crate::{editor, launch, tmux};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(2);

pub struct App {
    pub config_path: PathBuf,
    pub config: Option<Config>,
    pub load_error: Option<String>,
    pub selected: usize,
    pub running: HashSet<String>,
    pub message: Option<(String, bool)>, // (szöveg, hiba-e)
    pub confirm_stop: Option<String>,
    pub quit: bool,
    /// Ha be kell lépni egy tmux sessionbe (tmuxon kívül a fő ciklus kezeli).
    pub pending_attach: Option<String>,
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
            quit: false,
            pending_attach: None,
            last_refresh: Instant::now(),
        };
        app.reload();
        app.refresh();
        app
    }

    pub fn agents(&self) -> &[Agent] {
        self.config
            .as_ref()
            .map(|c| c.agents.as_slice())
            .unwrap_or(&[])
    }

    pub fn selected_agent(&self) -> Option<&Agent> {
        self.agents().get(self.selected)
    }

    pub fn is_running(&self, agent: &Agent) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| self.running.contains(&c.session_name(agent)))
    }

    pub fn reload(&mut self) {
        match Config::load(&self.config_path) {
            Ok(c) => {
                let bad = c.agents.iter().filter(|a| !a.is_valid()).count();
                self.message = Some(if bad > 0 {
                    (
                        format!("Konfig betöltve, {bad} hibás agent (lásd a részleteknél)"),
                        true,
                    )
                } else {
                    (format!("Konfig betöltve: {} agent", c.agents.len()), false)
                });
                self.config = Some(c);
                self.load_error = None;
            }
            Err(e) => {
                self.config = None;
                self.load_error = Some(format!("{e:#}"));
            }
        }
        self.selected = self.selected.min(self.agents().len().saturating_sub(1));
    }

    pub fn refresh(&mut self) {
        self.running = tmux::sessions();
        self.last_refresh = Instant::now();
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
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
        if let Some(name) = self.confirm_stop.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_agent(&name, |c, a| {
                    launch::stop(c, a).map(|_| format!("'{}' leállítva", a.name))
                });
                self.report(r);
            } else {
                self.info("Leállítás megszakítva");
            }
            return;
        }
        let n = self.agents().len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => self.selected = (self.selected + 1) % n,
            KeyCode::Char('k') | KeyCode::Up if n > 0 => {
                self.selected = (self.selected + n - 1) % n
            }
            KeyCode::Char('R') => {
                self.reload();
                self.refresh();
            }
            KeyCode::Char('s') => self.act(|c, a| {
                launch::start(c, a)
                    .map(|s| format!("'{}' elindítva ({s}), Enter: csatlakozás", a.name))
            }),
            KeyCode::Char('x') => {
                if let Some(a) = self.selected_agent() {
                    if self.is_running(a) {
                        let name = a.name.clone();
                        self.message = Some((format!("Leállítod '{name}'-t? (y/n)"), true));
                        self.confirm_stop = Some(name);
                    } else {
                        self.info(format!("'{}' nem fut", a.name));
                    }
                }
            }
            KeyCode::Char('r') => {
                let Some(name) = self.selected_agent().map(|a| a.name.clone()) else {
                    return;
                };
                self.reload();
                let r = self.with_agent(&name, |c, a| {
                    let s = c.session_name(a);
                    if tmux::has_session(&s) {
                        launch::stop(c, a)?;
                    }
                    launch::start(c, a).map(|_| format!("'{}' újraindítva", a.name))
                });
                self.report(r);
            }
            KeyCode::Enter => {
                if let (Some(c), Some(a)) = (self.config.as_ref(), self.selected_agent()) {
                    let s = c.session_name(a);
                    if tmux::has_session(&s) {
                        self.pending_attach = Some(s);
                    } else {
                        let m = format!("'{}' nem fut, előbb indítsd el (s)", a.name);
                        self.message = Some((m, true));
                    }
                }
            }
            KeyCode::Char('e') => {
                let r = self.with_selected(editor::open);
                match r {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor elindítva"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
    }

    fn act(&mut self, f: impl FnOnce(&Config, &Agent) -> Result<String>) {
        let r = self.with_selected(f);
        self.report(r);
    }

    fn with_selected<T>(&self, f: impl FnOnce(&Config, &Agent) -> Result<T>) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("nincs betöltött konfig"))?;
        let a = c
            .agents
            .get(self.selected)
            .ok_or_else(|| anyhow::anyhow!("nincs kiválasztott agent"))?;
        f(c, a)
    }

    fn with_agent<T>(&self, name: &str, f: impl FnOnce(&Config, &Agent) -> Result<T>) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("nincs betöltött konfig"))?;
        f(c, c.agent(name)?)
    }
}
