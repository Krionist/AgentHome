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
    /// Konfig fájl (alapból ~/.config/agenthome/projects.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Projektek, repók és agentek állapottal
    List,
    /// Agent indítása
    Start {
        /// projekt/repo/agent (vagy példány: projekt/repo/agent~2)
        name: String,
        /// Csak kiírja a parancsot (a fájlokat legenerálja), nem indít
        #[arg(long)]
        dry_run: bool,
    },
    /// Agent leállítása
    Stop {
        /// projekt/repo/agent (vagy példány: projekt/repo/agent~2)
        name: String,
    },
    /// Csatlakozás az agent tmux sessionjéhez
    Attach {
        /// projekt/repo/agent (vagy példány: projekt/repo/agent~2)
        name: String,
    },
    /// Új példány indítása az agentből (agent~2, ~3, …)
    Spawn {
        /// projekt/repo/agent
        name: String,
    },
    /// Editor megnyitása az agent munkamappájában
    Edit {
        /// projekt/repo/agent
        name: String,
    },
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
        /// Első prompt az indításkor (mint `claude "prompt"`)
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Agent törlése (a futó példányokat leállítja)
    Rm {
        /// projekt/repo/agent
        name: String,
    },
    /// Claude Code hook (belső): az állapotfájl frissítése a stdin-en kapott eseményből
    #[command(hide = true)]
    Hook { file: PathBuf },
}

fn main() {
    let cli = Cli::parse();
    let path = cli.config.unwrap_or_else(config::default_config_path);
    let res = match cli.cmd {
        Some(Cmd::Hook { file }) => {
            launch::hook(&file);
            Ok(())
        }
        None => {
            if !tmux::inside_tmux() {
                reexec_in_tmux(&path);
            }
            run_tui(path)
        }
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
            for p in &cfg.projects {
                println!("{}  {}", p.name, config::pretty(&p.file));
                p.error.iter().for_each(|e| println!("  hiba: {e}"));
                for r in &p.repos {
                    println!("  {}  {}", r.name, config::pretty(&r.path));
                    r.error.iter().for_each(|e| println!("    hiba: {e}"));
                    for a in &r.agents {
                        let state = launch::State::of(&cfg, a, 1, &running).label();
                        println!(
                            "    {:<24} {:<8} {:<36} mcp: {:<20} skillek: {}",
                            a.id,
                            state,
                            config::pretty(&a.dir),
                            a.mcp.join(","),
                            a.skills.join(",")
                        );
                        a.errors.iter().for_each(|e| println!("      hiba: {e}"));
                        for n in launch::extra_instances(&cfg, a, &running) {
                            let state = launch::State::of(&cfg, a, n, &running).label();
                            println!("    {:<24} {state}", a.instance_id(n));
                        }
                    }
                }
            }
        }
        Cmd::Start { name, dry_run } => {
            let (a, n) = cfg.instance(&name)?;
            if dry_run {
                let cmd = launch::prepare(&cfg, a, n)?;
                println!("cd {}", a.dir.display());
                println!("tmux new-session -d -s {} --", cfg.instance_session(a, n));
                for arg in cmd {
                    println!("  {arg:?}");
                }
            } else {
                let s = launch::start(&cfg, a, n)?;
                println!("'{name}' elindítva: {s}  (csatlakozás: agenthome attach {name})");
            }
        }
        Cmd::Spawn { name } => {
            let a = cfg.agent(&name)?;
            let (n, s) = launch::spawn(&cfg, a)?;
            let id = a.instance_id(n);
            println!("'{id}' elindítva: {s}  (csatlakozás: agenthome attach {id})");
        }
        Cmd::Stop { name } => {
            let (a, n) = cfg.instance(&name)?;
            launch::stop(&cfg, a, n)?;
            println!("'{name}' leállítva");
        }
        Cmd::Attach { name } => {
            let (a, n) = cfg.instance(&name)?;
            attach(&cfg.instance_session(a, n))?
        }
        Cmd::Hook { .. } => unreachable!("a main kezeli"),
        Cmd::Edit { name } => {
            if let Some(s) = editor::open(&cfg, cfg.agent(&name)?)? {
                attach(&s)?;
            }
        }
        Cmd::Add {
            repo,
            kind,
            name,
            prompt,
        } => {
            let id = cfg.add_agent(&repo, &kind, name.as_deref(), prompt.as_deref())?;
            println!("'{id}' létrehozva (indítás: agenthome start {id})");
        }
        Cmd::Rm { name } => {
            launch::stop_all(&cfg, cfg.agent(&name)?)?;
            cfg.remove_agent(&name)?;
            println!("'{name}' törölve");
        }
    }
    Ok(())
}

/// tmuxon kívül a TUI egy `agenthome` tmux sessionben indul újra (ha már van, oda csatlakozik),
/// hogy az agentek mellette, oldalsó panelben nyíljanak. Csak hibánál tér vissza.
// ponytail: fix "agenthome" session név, a tmux_prefix-től független.
fn reexec_in_tmux(path: &Path) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let err = std::process::Command::new("tmux")
        .args(["new-session", "-A", "-s", "agenthome"])
        .arg(exe)
        .arg("--config")
        .arg(path)
        .exec();
    eprintln!("tmux nem indítható ({err}), a TUI tmux nélkül fut");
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
                    // tmuxon belül oldalsó panelben nyílik, a TUI mellett.
                    if let Err(e) = app.show(&session, true) {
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
