//! tmux vezérlése a `tmux` parancs futtatásával.

use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};

fn run(args: &[&str]) -> Result<String> {
    let out = Command::new("tmux")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("a tmux nem futtatható (telepítve van?)")?;
    if !out.status.success() {
        bail!(
            "tmux {} hiba: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Pontos egyezésű target (különben a tmux prefix-egyezést is elfogad).
fn exact(session: &str) -> String {
    format!("={session}")
}

/// Az összes futó tmux session neve (ha nincs tmux szerver, üres).
pub fn sessions() -> HashSet<String> {
    run(&["list-sessions", "-F", "#{session_name}"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn has_session(session: &str) -> bool {
    run(&["has-session", "-t", &exact(session)]).is_ok()
}

/// Új leválasztott session a `cwd` mappában; a parancs argumentumlistaként megy át (shell nélkül).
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

/// tmuxon belül futunk-e.
pub fn inside_tmux() -> bool {
    std::env::var_os("TMUX").is_some_and(|v| !v.is_empty())
}

/// tmuxon belül átvált a sessionre (azonnal visszatér).
pub fn switch_client(session: &str) -> Result<()> {
    run(&["switch-client", "-t", &exact(session)]).map(|_| ())
}

/// tmuxon kívül csatlakozik; leválásig (`prefix d`) blokkol. A terminált a hívó adja át.
pub fn attach_blocking(session: &str) -> Result<()> {
    let status = Command::new("tmux")
        .args(["attach-session", "-t", &exact(session)])
        .status()
        .context("a tmux nem futtatható")?;
    if !status.success() {
        bail!("tmux attach sikertelen ({status})");
    }
    Ok(())
}
