mod app;
mod channel;
mod config;
mod editor;
mod launch;
mod mcp;
mod prefs;
mod store;
mod tasks;
mod theme;
mod tmux;
mod ui;
mod worktree;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "agenthome",
    version,
    about = "Manage predefined Claude Code agents in tmux"
)]
struct Cli {
    /// Config file (default ~/.config/agenthome/projects.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Projects, repos and agents with their state
    List {
        /// Agents as JSON (id, project, state, task, activity, dir), e.g. for a bar widget
        #[arg(long)]
        json: bool,
    },
    /// Start an agent
    Start {
        /// project/repo/agent or project/agent (or instance: …~2)
        name: String,
        /// Only prints the command (generates the files), does not start
        #[arg(long)]
        dry_run: bool,
        /// Forget the saved Claude Code session and start a fresh conversation
        #[arg(long)]
        fresh: bool,
    },
    /// Stop an agent
    Stop {
        /// project/repo/agent or project/agent (or instance: …~2)
        name: String,
    },
    /// Attach to the agent's tmux session
    Attach {
        /// project/repo/agent or project/agent (or instance: …~2)
        name: String,
    },
    /// Start a new instance of the agent (agent~2, ~3, …)
    Spawn {
        /// project/repo/agent or project/agent
        name: String,
    },
    /// Open an editor in the agent's working directory
    Edit {
        /// project/repo/agent or project/agent
        name: String,
    },
    /// New agent for a project or a repo, from a type (types: agents.toml)
    Add {
        /// project (project-level agent) or project/repo
        scope: String,
        /// Name of the type in agents.toml
        #[arg(long = "type")]
        kind: String,
        /// Agent name (defaults to the type name)
        #[arg(long)]
        name: Option<String>,
        /// First prompt at launch (like `claude "prompt"`)
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Delete an agent (stops running instances)
    Rm {
        /// project/repo/agent or project/agent
        name: String,
    },
    /// MCP server on stdio (lets a Claude Code agent manage AgentHome agents)
    Mcp {
        /// Only the channel tools, as the agent in $AGENTHOME_AGENT (every agent gets this one)
        #[arg(long)]
        channel: bool,
    },
    /// Tasks (for agents too): list, mark done/doing/todo, add
    Task {
        #[command(subcommand)]
        action: TaskCmd,
    },
    /// Agent channels: `project`, `project/repo` or `task-<id>`
    Channel {
        #[command(subcommand)]
        action: ChannelCmd,
    },
    /// Claude Code hook (internal): updates the status file from the event received on stdin
    #[command(hide = true)]
    Hook { file: PathBuf },
}

#[derive(Subcommand)]
enum ChannelCmd {
    /// Members with their state, then the last 50 messages
    Show { channel: String },
    /// Post as `user`; `@name` tags (and wakes or starts) an agent
    Post { channel: String, text: String },
}

#[derive(Subcommand)]
enum TaskCmd {
    /// List tasks grouped by day (subtasks indented under their parent)
    List {
        /// Only this project
        #[arg(long)]
        project: Option<String>,
        /// Include archived tasks
        #[arg(long)]
        all: bool,
    },
    /// Archive a done top-level task (with its subtasks), or all done tasks with --done
    Archive {
        /// Task id (not with --done)
        #[arg(required_unless_present = "done", conflicts_with = "done")]
        id: Option<u32>,
        /// Archive every done task
        #[arg(long)]
        done: bool,
        /// With --done: only this project (default: all projects)
        #[arg(long, requires = "done")]
        project: Option<String>,
    },
    /// Restore an archived task (with its subtasks)
    Unarchive { id: u32 },
    /// Mark a task done
    Done { id: u32 },
    /// Mark a task doing
    Doing { id: u32 },
    /// Mark a task todo
    Todo { id: u32 },
    /// Submit the result (Markdown on stdin) and move the task to review
    Result { id: u32 },
    /// Show a task's text (what an assigned agent should do)
    Show { id: u32 },
    /// Add a task
    Add {
        project: String,
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        /// Parent task id (makes it a subtask)
        #[arg(long)]
        parent: Option<u32>,
        /// Day: today (default), tomorrow, YYYY-MM-DD, MM-DD, +N, -N, mon..sun or none
        #[arg(long, allow_hyphen_values = true)]
        day: Option<String>,
        /// Priority: none (default), low, med or high
        #[arg(long, default_value = "none")]
        priority: String,
    },
    /// Move a top-level task to another day (today, tomorrow, YYYY-MM-DD, MM-DD, +N, -N, mon..sun, none)
    Move {
        id: u32,
        #[arg(allow_hyphen_values = true)]
        day: String,
    },
    /// Move a top-level task to today
    Today { id: u32 },
    /// Set a top-level task's priority (none, low, med, high)
    Priority { id: u32, priority: String },
    /// Set what a top-level task depends on (the full list; none: clears it)
    Depends {
        id: u32,
        /// Ids of top-level tasks of the same project that must be done first
        on: Vec<u32>,
    },
}

/// `agenthome task ...`: works on tasks.json only, never loads the config.
fn run_task(action: TaskCmd) -> Result<()> {
    use tasks::Status;
    let path = tasks::default_path();
    let today = tasks::today();
    match action {
        TaskCmd::List { project, all } => {
            tasks::cli_list(&path, project.as_deref(), all, today, tasks::now())?
                .iter()
                .for_each(|l| println!("{l}"))
        }
        TaskCmd::Archive {
            id: Some(id),
            done: false,
            ..
        } => println!("{}", tasks::cli_archive(&path, id, false)?),
        TaskCmd::Archive { project, .. } => {
            println!("{}", tasks::cli_archive_done(&path, project.as_deref())?)
        }
        TaskCmd::Unarchive { id } => println!("{}", tasks::cli_archive(&path, id, true)?),
        TaskCmd::Done { id } => {
            println!("{}", tasks::cli_set(&path, id, Status::Done, tasks::now())?)
        }
        TaskCmd::Doing { id } => println!(
            "{}",
            tasks::cli_set(&path, id, Status::Doing, tasks::now())?
        ),
        TaskCmd::Todo { id } => {
            println!("{}", tasks::cli_set(&path, id, Status::Todo, tasks::now())?)
        }
        TaskCmd::Show { id } => println!(
            "{}",
            tasks::cli_show(&path, &tasks::results_dir(), id, tasks::now())?
        ),
        TaskCmd::Result { id } => {
            use std::io::{IsTerminal, Read};
            let mut input = String::new();
            if std::io::stdin().is_terminal() {
                anyhow::bail!("pipe the Markdown result on stdin (e.g. with a heredoc)");
            }
            std::io::stdin().read_to_string(&mut input)?;
            println!(
                "{}",
                tasks::cli_result(&path, &tasks::results_dir(), id, &input)?
            )
        }
        TaskCmd::Add {
            project,
            title,
            description,
            parent,
            day,
            priority,
        } => {
            let day = match day {
                Some(d) => tasks::parse_day(&d, today)?,
                None => Some(today),
            };
            let priority = tasks::Priority::parse(&priority)?;
            println!(
                "{}",
                tasks::cli_add(&path, &project, &title, &description, parent, day, priority)?
            )
        }
        TaskCmd::Move { id, day } => println!("{}", tasks::cli_move(&path, id, &day, today)?),
        TaskCmd::Today { id } => println!("{}", tasks::cli_move(&path, id, "today", today)?),
        TaskCmd::Depends { id, on } => println!("{}", tasks::cli_depends(&path, id, on)?),
        TaskCmd::Priority { id, priority } => {
            println!("{}", tasks::cli_priority(&path, id, &priority)?)
        }
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    if let Some(Cmd::Hook { file }) = &cli.cmd {
        launch::hook(file);
        return;
    }
    if let Some(Cmd::Task { .. }) = &cli.cmd {
        let Some(Cmd::Task { action }) = cli.cmd else {
            unreachable!()
        };
        if let Err(e) = run_task(action) {
            eprintln!("Error: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    // A broken prefs.json must not stop us: fall back to defaults and say so.
    let (prefs, prefs_err) = match prefs::load() {
        Ok(p) => (p, None),
        Err(e) => (prefs::Prefs::default(), Some(format!("{e:#}"))),
    };
    let path = cli
        .config
        .or_else(|| prefs.config_path.clone())
        .unwrap_or_else(config::default_config_path);
    // First run: the default config files (only at the default location, never over existing ones).
    // Called after the tmux re-exec, which passes the path back as --config: so compare paths.
    let defaults = || -> Option<String> {
        if path != config::default_config_path() {
            return None;
        }
        match config::write_defaults(&path) {
            Ok(created) if !created.is_empty() => Some(format!(
                "Created default config in {}: {}",
                path.parent().unwrap_or(&path).display(),
                created.join(", ")
            )),
            Ok(_) => None,
            Err(e) => Some(format!("cannot create the default config: {e:#}")),
        }
    };
    let res = match cli.cmd {
        Some(Cmd::Hook { .. } | Cmd::Task { .. }) => unreachable!("handled above"),
        Some(Cmd::Mcp { channel }) => {
            defaults();
            mcp::run(&path, channel)
        }
        None => {
            if !tmux::inside_tmux() {
                reexec_in_tmux(&path);
            }
            let notice = defaults();
            run_tui(path, prefs, prefs_err, notice)
        }
        Some(cmd) => {
            if let Some(n) = defaults() {
                eprintln!("{n}");
            }
            if let Some(e) = prefs_err {
                eprintln!("warning: {e} (using default preferences)");
            }
            run_cmd(&path, &prefs, cmd)
        }
    };
    if let Err(e) = res {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

/// State column of `list`: `stopped resume` when a saved session can be resumed.
fn list_state(
    cfg: &config::Config,
    a: &config::Agent,
    n: u32,
    running: &std::collections::HashSet<String>,
) -> String {
    let st = launch::State::of(cfg, a, n, running);
    match launch::resumable_session(a, n) {
        Some(_) if st == launch::State::Stopped => format!("{} resume", st.label()),
        _ => st.label().to_string(),
    }
}

fn run_cmd(path: &Path, prefs: &prefs::Prefs, cmd: Cmd) -> Result<()> {
    let mut cfg = config::Config::load(path)?;
    if matches!(
        cmd,
        Cmd::Start { .. } | Cmd::Spawn { .. } | Cmd::Channel { .. }
    ) && let Some(w) = prefs.apply(&mut cfg)
    {
        eprintln!("{w}");
    }
    match cmd {
        Cmd::List { json: true } => {
            // A broken tasks.json only drops the task list.
            let tasks = tasks::load(&tasks::default_path()).unwrap_or_default();
            println!("{}", launch::agents_json(&cfg, &tmux::sessions(), &tasks))
        }
        Cmd::List { json: false } => {
            let running = tmux::sessions();
            let print_agents = |agents: &[config::Agent], indent: &str| {
                for a in agents {
                    let state = list_state(&cfg, a, 1, &running);
                    println!(
                        "{indent}{:<24} {:<15} {:<36} mcp: {:<20} skills: {}",
                        a.id,
                        state,
                        config::pretty(&a.dir),
                        a.mcp.join(","),
                        a.skills.join(",")
                    );
                    a.errors
                        .iter()
                        .for_each(|e| println!("{indent}  error: {e}"));
                    for n in launch::extra_instances(&cfg, a, &running) {
                        let state = list_state(&cfg, a, n, &running);
                        println!("{indent}{:<24} {state}", a.instance_id(n));
                    }
                }
            };
            for p in &cfg.projects {
                println!(
                    "{}  {}  dir: {}",
                    p.name,
                    config::pretty(&p.file),
                    config::pretty(&p.dir)
                );
                p.error.iter().for_each(|e| println!("  error: {e}"));
                print_agents(&p.agents, "  ");
                for r in &p.repos {
                    println!("  {}  {}", r.name, config::pretty(&r.path));
                    r.error.iter().for_each(|e| println!("    error: {e}"));
                    print_agents(&r.agents, "    ");
                }
            }
        }
        Cmd::Start {
            name,
            dry_run,
            fresh,
        } => {
            let (a, n) = cfg.instance(&name)?;
            if dry_run {
                let cmd = launch::prepare(&cfg, a, n, fresh)?;
                println!("cd {}", a.dir.display());
                println!("tmux new-session -d -s {} --", cfg.instance_session(a, n));
                for arg in cmd {
                    println!("  {arg:?}");
                }
            } else {
                let s = if fresh {
                    launch::start_fresh(&cfg, a, n)?
                } else {
                    launch::start(&cfg, a, n)?
                };
                println!("'{name}' started: {s}  (attach: agenthome attach {name})");
            }
        }
        Cmd::Spawn { name } => {
            let a = cfg.agent(&name)?;
            let (n, s) = launch::spawn(&cfg, a)?;
            let id = a.instance_id(n);
            println!("'{id}' started: {s}  (attach: agenthome attach {id})");
        }
        Cmd::Stop { name } => {
            let (a, n) = cfg.instance(&name)?;
            launch::stop(&cfg, a, n)?;
            println!("'{name}' stopped");
        }
        Cmd::Attach { name } => {
            let (a, n) = cfg.instance(&name)?;
            attach(&cfg.instance_session(a, n))?
        }
        Cmd::Hook { .. } | Cmd::Mcp { .. } | Cmd::Task { .. } => unreachable!("handled in main"),
        Cmd::Edit { name } => {
            if let Some(s) = editor::open(&cfg, cfg.agent(&name)?)? {
                attach(&s)?;
            }
        }
        Cmd::Add {
            scope,
            kind,
            name,
            prompt,
        } => {
            let id = cfg.add_agent(&scope, &kind, name.as_deref(), prompt.as_deref())?;
            println!("'{id}' created (start: agenthome start {id})");
        }
        Cmd::Rm { name } => {
            let a = cfg.agent(&name)?;
            launch::stop_all(&cfg, a)?;
            cfg.remove_agent(&name)?;
            launch::clean_agent(a);
            println!("'{name}' deleted");
        }
        Cmd::Channel {
            action: ChannelCmd::Post { channel: ch, text },
        } => println!("{}", channel::post(&cfg, &ch, channel::USER, &text)?),
        Cmd::Channel {
            action: ChannelCmd::Show { channel: ch },
        } => {
            let ch = channel::normalize(&ch);
            let all = tasks::load(&tasks::default_path())?;
            let running = tmux::sessions();
            println!("#{ch}");
            for a in channel::members(&cfg, &all, &ch)? {
                println!("  {}  {}", a.id, list_state(&cfg, a, 1, &running));
            }
            let m = channel::messages(&ch);
            for msg in &m[m.len().saturating_sub(50)..] {
                println!("{}", channel::format(msg));
            }
        }
    }
    Ok(())
}

/// Outside tmux the TUI restarts inside an `agenthome` tmux session (attaching if one exists),
/// so agents open below it in a bottom pane. Returns only on error.
// ponytail: fixed "agenthome" session name, independent of tmux_prefix.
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
    eprintln!("cannot start tmux ({err}), the TUI runs without tmux");
}

fn attach(session: &str) -> Result<()> {
    if tmux::inside_tmux() {
        tmux::switch_client(session)
    } else {
        tmux::attach_blocking(session)
    }
}

fn run_tui(
    path: PathBuf,
    prefs: prefs::Prefs,
    warning: Option<String>,
    notice: Option<String>,
) -> Result<()> {
    let mut terminal = ratatui::init();
    execute!(std::io::stdout(), EnableMouseCapture)?;
    let mut app = app::App::new(path, prefs, warning);
    if let Some(n) = notice
        && app.message.is_none()
    {
        app.message = Some((n, false));
    }
    let res = (|| -> Result<()> {
        while !app.quit {
            theme::reload_if_changed();
            terminal.draw(|f| ui::draw(f, &app))?;
            app.tick()?;
            if std::mem::take(&mut app.pending_edit) {
                disable_raw_mode()?;
                execute!(std::io::stdout(), DisableMouseCapture, LeaveAlternateScreen)?;
                app.external_edit();
                enable_raw_mode()?;
                execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
                terminal.clear().context("cannot restore the terminal")?;
            }
            if let Some(session) = app.pending_attach.take() {
                app.remember_opened(&session);
                if tmux::inside_tmux() {
                    // Inside tmux: popup, window or bottom pane, by the open mode (a popup blocks here).
                    if let Err(e) = app.show(&session, true) {
                        app.message = Some((format!("{e:#}"), true));
                    }
                    terminal.clear().context("cannot restore the terminal")?;
                } else {
                    // Suspend the TUI while the user is in the tmux session.
                    disable_raw_mode()?;
                    execute!(std::io::stdout(), DisableMouseCapture, LeaveAlternateScreen)?;
                    let r = tmux::attach_blocking(&session);
                    enable_raw_mode()?;
                    execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
                    terminal.clear().context("cannot restore the terminal")?;
                    if let Err(e) = r {
                        app.message = Some((format!("{e:#}"), true));
                    }
                }
                app.refresh();
            }
        }
        Ok(())
    })();
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    res
}
