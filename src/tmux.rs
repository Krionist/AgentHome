//! Controls tmux by running the `tmux` command.

use crate::prefs::OpenMode;
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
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
    [
        strs(&["send-keys", "-t", &t, "-l", text]),
        strs(&["send-keys", "-t", &t, "Enter"]),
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

/// Whether a client is attached to the session (someone is looking at it).
pub fn is_attached(session: &str) -> bool {
    let target = format!("{}:", exact(session));
    run(&[
        "display-message",
        "-p",
        "-t",
        &target,
        "#{session_attached}",
    ])
    .is_ok_and(|s| s.trim() != "0")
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

/// Split view: a pane opened below `pane` (or right of it with `side`), running a nested client
/// attached to the session. Focus stays on the calling pane. Returns the new pane's id.
// ponytail: fixed 60% size; can move to settings if needed.
pub fn open_viewer(pane: &str, session: &str, side: bool) -> Result<String> {
    let target = exact(session);
    let out = run(&[
        "split-window",
        if side { "-h" } else { "-v" },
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

/// The nested client command shared by all open modes (`TMUX` unset so tmux allows nesting).
fn attach_cmd(session: &str) -> String {
    let t = exact(session);
    let safe = |c: char| c.is_ascii_alphanumeric() || "=_-.~:@".contains(c);
    let t = if t.chars().all(safe) {
        t
    } else {
        format!("'{}'", t.replace('\'', "'\\''"))
    };
    format!("env -u TMUX tmux attach-session -t {t}")
}

/// Human form of tmux's `prefix` option (`C-a`, `` ` ``, ...); `C-b` when unknown.
pub fn parse_prefix(out: &str) -> String {
    match out.trim() {
        "" | "None" => "C-b".to_string(),
        p => p.to_string(),
    }
}

/// The running tmux's prefix key.
pub fn prefix_key() -> String {
    parse_prefix(&run(&["show-options", "-gv", "prefix"]).unwrap_or_default())
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// `display-popup` arguments: a 92% popup holding a nested client; closing it = detaching.
fn popup_args(session: &str, title: &str, prefix: &str) -> Vec<String> {
    let mut args: Vec<String> = strs(&["display-popup", "-E", "-w", "92%", "-h", "92%", "-T"]);
    args.push(format!(" {title} — {prefix} d to close "));
    args.push(attach_cmd(session));
    args
}

/// Name of the tmux window that shows `session`.
fn window_name(session: &str) -> String {
    format!("ah:{session}")
}

/// `new-window` arguments (in the TUI's own tmux session `own`); prints the new window id.
fn window_args(own: &str, session: &str) -> Vec<String> {
    let mut args: Vec<String> = strs(&["new-window", "-t"]);
    args.push(format!("{}:", exact(own)));
    args.extend(strs(&["-n"]));
    args.push(window_name(session));
    args.extend(strs(&["-P", "-F", "#{window_id}"]));
    args.push(attach_cmd(session));
    args
}

/// Id of the window called `name` in `list-windows -F '#{window_id} #{window_name}'` output.
fn find_window(list: &str, name: &str) -> Option<String> {
    list.lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(_, n)| *n == name)
        .map(|(id, _)| id.to_string())
}

/// (session name, window index) of a pane, from `display-message` output `<session>\t<index>`.
fn parse_own(out: &str) -> Option<(String, String)> {
    let (s, i) = out.trim_end().split_once('\t')?;
    (!s.is_empty() && !i.is_empty()).then(|| (s.to_string(), i.to_string()))
}

/// Opens `session` in a popup or window (not `Pane`: that is the app's bottom view). `own` is the
/// TUI's pane. A popup blocks until it is closed. Returns a status message for the user, if any.
pub fn open_session(
    mode: OpenMode,
    own: &str,
    session: &str,
    title: &str,
) -> Result<Option<String>> {
    match mode {
        OpenMode::Popup => {
            let mut args = popup_args(session, title, &prefix_key());
            args.splice(1..1, ["-t".to_string(), own.to_string()]);
            run(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
            Ok(None)
        }
        OpenMode::Window => {
            let info = run(&[
                "display-message",
                "-p",
                "-t",
                own,
                "#{session_name}\t#{window_index}",
            ])?;
            let (own_session, own_index) =
                parse_own(&info).context("cannot determine the TUI's tmux session")?;
            let list = run(&[
                "list-windows",
                "-t",
                &format!("{}:", exact(&own_session)),
                "-F",
                "#{window_id} #{window_name}",
            ])?;
            let id = match find_window(&list, &window_name(session)) {
                Some(id) => id,
                None => {
                    let args = window_args(&own_session, session);
                    run(&args.iter().map(String::as_str).collect::<Vec<_>>())?
                        .trim()
                        .to_string()
                }
            };
            run(&["select-window", "-t", &id])?;
            Ok(Some(format!(
                "Opened in window '{}' (back to AgentHome: {} {own_index} or {0} w)",
                window_name(session),
                prefix_key()
            )))
        }
        OpenMode::Pane | OpenMode::Side => bail!("split modes are handled by the app"),
    }
}

pub fn kill_pane(pane: &str) -> Result<()> {
    run(&["kill-pane", "-t", pane]).map(|_| ())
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

/// Memory (RSS, KiB) of each session: all its panes' process trees (agent, MCP servers, builds).
pub fn session_mem() -> HashMap<String, u64> {
    let Ok(out) = run(&["list-panes", "-a", "-F", "#{session_name} #{pane_pid}"]) else {
        return HashMap::new();
    };
    let procs = read_procs();
    let mut m = HashMap::new();
    for (s, pid) in out
        .lines()
        .filter_map(|l| l.rsplit_once(' '))
        .filter_map(|(s, p)| Some((s, p.parse().ok()?)))
    {
        *m.entry(s.to_string()).or_default() += tree_rss(&procs, pid);
    }
    m
}

/// System RAM in use, percent (`MemTotal - MemAvailable` of `/proc/meminfo`).
pub fn ram_used_percent() -> Option<u8> {
    meminfo_used_percent(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn meminfo_used_percent(s: &str) -> Option<u8> {
    let kib = |key: &str| -> Option<u64> {
        s.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    let (total, avail) = (kib("MemTotal")?, kib("MemAvailable")?);
    (total > 0).then(|| (total.saturating_sub(avail) * 100 / total) as u8)
}

/// pid -> (ppid, RSS KiB) of every process, from `/proc/<pid>/stat`.
fn read_procs() -> HashMap<u32, (u32, u64)> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            // After the `(comm)`: state ppid ... rss is the 22nd field (in pages).
            let f: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            // ponytail: assumes 4 KiB pages (x86_64, most arm64); read sysconf if others matter.
            Some((
                pid,
                (f.get(1)?.parse().ok()?, f.get(21)?.parse::<u64>().ok()? * 4),
            ))
        })
        .collect()
}

/// RSS sum of `root` and all its descendants.
fn tree_rss(procs: &HashMap<u32, (u32, u64)>, root: u32) -> u64 {
    let mut sum = 0;
    let mut todo = vec![root];
    while let Some(p) = todo.pop() {
        sum += procs.get(&p).map_or(0, |v| v.1);
        todo.extend(procs.iter().filter(|(_, v)| v.0 == p).map(|(k, _)| *k));
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_percent() {
        let m = "MemTotal:       1000 kB\nMemFree: 10 kB\nMemAvailable:    250 kB\n";
        assert_eq!(meminfo_used_percent(m), Some(75));
        assert_eq!(meminfo_used_percent("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn tree_rss_sums_descendants_only() {
        let procs = HashMap::from([
            (1, (0, 5)),
            (10, (1, 100)),
            (11, (10, 20)),
            (12, (10, 3)),
            (20, (1, 999)),
        ]);
        assert_eq!(tree_rss(&procs, 10), 123);
        assert_eq!(tree_rss(&procs, 42), 0);
        assert!(read_procs().contains_key(&std::process::id()));
    }

    #[test]
    fn send_line_builds_literal_then_enter() {
        let [a, b] = send_line_args("s-dev", "hi `x`");
        assert_eq!(a, ["send-keys", "-t", "=s-dev:", "-l", "hi `x`"]);
        assert_eq!(b, ["send-keys", "-t", "=s-dev:", "Enter"]);
    }

    #[test]
    fn popup_command_line() {
        let a = popup_args("agenthome-shop-dev", "shop/dev", "C-a");
        assert_eq!(
            &a[..7],
            ["display-popup", "-E", "-w", "92%", "-h", "92%", "-T"]
        );
        assert_eq!(a[7], " shop/dev — C-a d to close ");
        assert_eq!(
            a[8],
            "env -u TMUX tmux attach-session -t =agenthome-shop-dev"
        );
        assert_eq!(a.len(), 9);
    }

    #[test]
    fn attach_cmd_quotes_odd_names() {
        assert!(attach_cmd("a'b c").ends_with("-t '=a'\\''b c'"));
    }

    #[test]
    fn window_command_and_lookup() {
        let a = window_args("agenthome", "s-dev");
        assert_eq!(
            &a[..5],
            ["new-window", "-t", "=agenthome:", "-n", "ah:s-dev"]
        );
        assert_eq!(
            a.last().unwrap(),
            "env -u TMUX tmux attach-session -t =s-dev"
        );
        let list = "@1 agenthome\n@4 ah:s-dev\n@5 ah:other\n";
        assert_eq!(find_window(list, "ah:s-dev").as_deref(), Some("@4"));
        assert_eq!(find_window(list, "ah:nope"), None);
        assert_eq!(find_window("", "ah:s-dev"), None);
        assert_eq!(
            parse_own("agenthome\t2\n"),
            Some(("agenthome".into(), "2".into()))
        );
        assert_eq!(parse_own("\n"), None);
    }

    #[test]
    fn prefix_parsing() {
        assert_eq!(parse_prefix("C-a\n"), "C-a");
        assert_eq!(parse_prefix("C-b"), "C-b");
        assert_eq!(parse_prefix("`\n"), "`");
        assert_eq!(parse_prefix(""), "C-b");
        assert_eq!(parse_prefix("None\n"), "C-b");
        assert_eq!(prefix_key(), "C-b", "no tmux in tests");
    }

    #[test]
    fn open_session_needs_tmux_and_rejects_pane() {
        assert!(open_session(OpenMode::Popup, "%1", "s", "t").is_err());
        assert!(open_session(OpenMode::Window, "%1", "s", "t").is_err());
        assert!(open_session(OpenMode::Pane, "%1", "s", "t").is_err());
    }
}
