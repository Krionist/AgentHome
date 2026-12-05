//! Controls tmux by running the `tmux` command.

use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

fn run(args: &[&str]) -> Result<String> {
    // Tests never touch a real tmux server.
    #[cfg(test)]
    bail!("tmux is disabled in tests ({})", args.join(" "));
    #[cfg(not(test))]
    run_real(args)
}

#[cfg(not(test))]
fn run_real(args: &[&str]) -> Result<String> {
    use std::process::Stdio;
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

/// tmux argument lists that type `text` (literally) into the session and press Enter.
fn send_line_args(session: &str, text: &str) -> [Vec<String>; 2] {
    // `send-keys` takes a pane target; `=name` alone is not one, `=name:` is (active pane of the session).
    let t = format!("{}:", exact(session));
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    [
        a(&["send-keys", "-t", &t, "-l", text]),
        a(&["send-keys", "-t", &t, "Enter"]),
    ]
}

/// Types one line into the session and presses Enter.
pub fn send_line(session: &str, text: &str) -> Result<()> {
    for args in send_line_args(session, &text.replace(['\n', '\r'], " ")) {
        run(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    }
    Ok(())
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

/// Bottom view: a pane opened below `pane`, running a nested client attached to the session.
/// Focus stays on the calling pane. Returns the new pane's id.
// ponytail: fixed 60% height; can move to settings if needed.
pub fn open_viewer(pane: &str, session: &str) -> Result<String> {
    let target = exact(session);
    let out = run(&[
        "split-window",
        "-v",
        "-d",
        "-l",
        "60%",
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

/// Switches the bottom view's nested client to another session (the client name is the pane's tty).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_line_builds_literal_then_enter() {
        let [a, b] = send_line_args("s-dev", "hi `x`");
        assert_eq!(a, ["send-keys", "-t", "=s-dev:", "-l", "hi `x`"]);
        assert_eq!(b, ["send-keys", "-t", "=s-dev:", "Enter"]);
    }
}
