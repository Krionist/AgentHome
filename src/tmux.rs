//! Controls tmux by running the `tmux` command.

use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};

fn run(args: &[&str]) -> Result<String> {
    let out = Command::new("tmux")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("cannot run tmux (is it installed?)")?;
    if !out.status.success() {
        bail!(
            "tmux {} error: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Exact-match target (otherwise tmux also accepts prefix matches).
fn exact(session: &str) -> String {
    format!("={session}")
}

/// Names of all running tmux sessions (empty if there is no tmux server).
pub fn sessions() -> HashSet<String> {
    run(&["list-sessions", "-F", "#{session_name}"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn has_session(session: &str) -> bool {
    run(&["has-session", "-t", &exact(session)]).is_ok()
}

/// New detached session in `cwd`; the command is passed as an argument list (no shell).
pub fn new_session(session: &str, cwd: &Path, cmd: &[String]) -> Result<()> {
    let cwd = cwd.to_string_lossy();
    let mut args: Vec<&str> = vec!["new-session", "-d", "-s", session, "-c", &cwd];
    args.extend(cmd.iter().map(String::as_str));
    run(&args).map(|_| ())
}

pub fn kill_session(session: &str) -> Result<()> {
    run(&["kill-session", "-t", &exact(session)]).map(|_| ())
}

pub fn new_window(session: &str, cwd: &Path, name: &str, cmd: &[String]) -> Result<()> {
    let cwd = cwd.to_string_lossy();
    let target = format!("{}:", exact(session));
    let mut args: Vec<&str> = vec!["new-window", "-t", &target, "-c", &cwd, "-n", name];
    args.extend(cmd.iter().map(String::as_str));
    run(&args).map(|_| ())
}

pub fn split_window(session: &str, cwd: &Path, cmd: &[String]) -> Result<()> {
    let cwd = cwd.to_string_lossy();
    let target = format!("{}:", exact(session));
    let mut args: Vec<&str> = vec!["split-window", "-h", "-t", &target, "-c", &cwd];
    args.extend(cmd.iter().map(String::as_str));
    run(&args).map(|_| ())
}

/// Whether we are running inside tmux.
pub fn inside_tmux() -> bool {
    std::env::var_os("TMUX").is_some_and(|v| !v.is_empty())
}

/// Side view: a pane opened to the right of `pane`, running a nested client attached to the session.
/// Focus stays on the calling pane. Returns the new pane's id.
// ponytail: fixed 65% width; can move to settings if needed.
pub fn open_viewer(pane: &str, session: &str) -> Result<String> {
    let target = exact(session);
    let out = run(&[
        "split-window",
        "-h",
        "-d",
        "-l",
        "65%",
        "-t",
        pane,
        "-P",
        "-F",
        "#{pane_id}",
        "env",
        "-u",
        "TMUX",
        "tmux",
        "attach-session",
        "-t",
        &target,
    ])?;
    Ok(out.trim().to_string())
}

/// Switches the side view's nested client to another session (the client name is the pane's tty).
pub fn viewer_switch(pane: &str, session: &str) -> Result<()> {
    let tty = run(&["display-message", "-p", "-t", pane, "#{pane_tty}"])?;
    run(&["switch-client", "-c", tty.trim(), "-t", &exact(session)]).map(|_| ())
}

/// Whether the pane still exists.
pub fn pane_alive(pane: &str) -> bool {
    run(&["display-message", "-p", "-t", pane, "#{pane_id}"]).is_ok_and(|s| s.trim() == pane)
}

pub fn select_pane(pane: &str) -> Result<()> {
    run(&["select-pane", "-t", pane]).map(|_| ())
}

/// Our own pane id (inside tmux).
pub fn own_pane() -> Option<String> {
    std::env::var("TMUX_PANE").ok().filter(|s| !s.is_empty())
}

/// Inside tmux, switches to the session (returns immediately).
pub fn switch_client(session: &str) -> Result<()> {
    run(&["switch-client", "-t", &exact(session)]).map(|_| ())
}

/// Outside tmux, attaches; blocks until detach (`prefix d`). The caller hands over the terminal.
pub fn attach_blocking(session: &str) -> Result<()> {
    let status = Command::new("tmux")
        .args(["attach-session", "-t", &exact(session)])
        .status()
        .context("cannot run tmux")?;
    if !status.success() {
        bail!("tmux attach sikertelen ({status})");
    }
    Ok(())
}
