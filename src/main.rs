mod app;
mod config;
mod editor;
mod launch;
mod store;
mod tmux;
mod ui;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "agenthome",
    version,
    about = "Előre definiált Claude Code agentek kezelése tmuxban"
)]
struct Cli {
    /// Konfig fájl (alapból ~/.config/agenthome/agents.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Agentek listája állapottal
    List,
    /// Agent indítása
    Start {
        name: String,
        /// Csak kiírja a parancsot (a fájlokat legenerálja), nem indít
        #[arg(long)]
        dry_run: bool,
    },
    /// Agent leállítása
    Stop { name: String },
    /// Csatlakozás az agent tmux sessionjéhez
    Attach { name: String },
    /// Editor megnyitása az agent munkamappájában
    Edit { name: String },
    /// Új agent egy repóhoz, egy típusból (típusok: agents.toml)
    Add {
        /// projekt/repo
        repo: String,
        /// Az agents.toml típusának neve
        #[arg(long = "type")]
        kind: String,
        /// Az agent neve (alapból a típus neve)
        #[arg(long)]
        name: Option<String>,
    },
    /// Agent törlése (a futó példányokat leállítja)
    Rm {
        /// projekt/repo/agent
        name: String,
    },
}

fn main() {
    let cli = Cli::parse();
    let path = cli.config.unwrap_or_else(config::default_config_path);
    let res = match cli.cmd {
        None => run_tui(path),
        Some(cmd) => run_cmd(&path, cmd),
    };
    if let Err(e) = res {
        eprintln!("Hiba: {e:#}");
        std::process::exit(1);
    }
}

fn run_cmd(path: &Path, cmd: Cmd) -> Result<()> {
    let cfg = config::Config::load(path)?;
    match cmd {
        Cmd::List => {
            let running = tmux::sessions();
            for a in &cfg.agents {
                let state = if !a.is_valid() {
                    "hibás"
                } else if running.contains(&cfg.session_name(a)) {
                    "fut"
                } else {
                    "áll"
                };
                println!(
                    "{:<16} {:<6} {:<40} mcp: {:<20} skillek: {}",
                    a.name,
                    state,
                    a.workdir,
                    a.mcp.join(","),
                    a.skills.join(",")
                );
                for e in &a.errors {
                    println!("    hiba: {e}");
                }
            }
        }
        Cmd::Start { name, dry_run } => {
            let a = cfg.agent(&name)?;
            if dry_run {
                let cmd = launch::prepare(&cfg, a)?;
                println!("cd {}", a.workdir_path().display());
                println!("tmux new-session -d -s {} --", cfg.session_name(a));
                for arg in cmd {
                    println!("  {arg:?}");
                }
            } else {
                let s = launch::start(&cfg, a)?;
                println!("'{name}' elindítva: {s}  (csatlakozás: agenthome attach {name})");
            }
        }
        Cmd::Stop { name } => {
            launch::stop(&cfg, cfg.agent(&name)?)?;
            println!("'{name}' leállítva");
        }
        Cmd::Attach { name } => attach(&cfg.session_name(cfg.agent(&name)?))?,
        Cmd::Edit { name } => {
            if let Some(s) = editor::open(&cfg, cfg.agent(&name)?)? {
                attach(&s)?;
            }
        Cmd::Add { repo, kind, name } => {
            let id = cfg.add_agent(&repo, &kind, name.as_deref())?;
            println!("'{id}' létrehozva (indítás: agenthome start {id})");
        }
        Cmd::Rm { name } => {
            launch::stop_all(&cfg, cfg.agent(&name)?)?;
            cfg.remove_agent(&name)?;
            println!("'{name}' törölve");
        }
        }
    }
    Ok(())
}

fn attach(session: &str) -> Result<()> {
    if tmux::inside_tmux() {
        tmux::switch_client(session)
    } else {
        tmux::attach_blocking(session)
    }
}

fn run_tui(path: PathBuf) -> Result<()> {
    let mut terminal = ratatui::init();
    let mut app = app::App::new(path);
    let res = (|| -> Result<()> {
        while !app.quit {
            terminal.draw(|f| ui::draw(f, &app))?;
            app.tick()?;
            if let Some(session) = app.pending_attach.take() {
                if tmux::inside_tmux() {
                    if let Err(e) = tmux::switch_client(&session) {
                        app.message = Some((format!("{e:#}"), true));
                    }
                } else {
                    // A TUI felfüggesztése, amíg a felhasználó a tmux sessionben van.
                    disable_raw_mode()?;
                    execute!(std::io::stdout(), LeaveAlternateScreen)?;
                    let r = tmux::attach_blocking(&session);
                    enable_raw_mode()?;
                    execute!(std::io::stdout(), EnterAlternateScreen)?;
                    terminal
                        .clear()
                        .context("a terminál nem állítható vissza")?;
                    if let Err(e) = r {
                        app.message = Some((format!("{e:#}"), true));
                    }
                }
                app.refresh();
            }
        }
        Ok(())
    })();
    ratatui::restore();
    res
}
