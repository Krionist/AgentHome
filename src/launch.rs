//! Files needed for launch (mcp.json, plugin dir) and assembly of the `claude` command.

use crate::config::{Agent, Config, state_dir};
use crate::tmux;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Agent state; the order is by importance (a group row shows the most important).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Invalid,
    Stopped,
    Idle,
    Done,
    Working,
    Blocked,
}

impl State {
    /// State of the agent's instance `n`. `running`: names of running tmux sessions.
    pub fn of(cfg: &Config, agent: &Agent, n: u32, running: &HashSet<String>) -> State {
        if !agent.is_valid() {
            return State::Invalid;
        }
        if !running.contains(&cfg.instance_session(agent, n)) {
            return State::Stopped;
        }
        match fs::read_to_string(status_file(agent, n)).as_deref() {
            Ok("working") => State::Working,
            Ok("blocked") => State::Blocked,
            Ok("done") => State::Done,
            _ => State::Idle,
        }
    }

    /// Whether a line may be typed into the agent's session: only when it waits for input
    /// (a working/blocked agent might be showing an approval prompt).
    pub fn should_wake(self) -> bool {
        matches!(self, State::Idle | State::Done)
    }

    pub fn label(self) -> &'static str {
        match self {
            State::Invalid => "invalid",
            State::Stopped => "stopped",
            State::Idle => "idle",
            State::Done => "done",
            State::Working => "working",
            State::Blocked => "blocked",
        }
    }
}

// ponytail: a project-level id `p/x` gives the dir `p/x/`, which is also the parent of the repo-level
// `p/x/<agent>/` dirs when a repo is named `x`. The files here (status, info.json, settings.json,
// mcp.json, plugin) only clash with an agent of one of those names; not guarded on purpose.
fn agent_dir(agent: &Agent, n: u32) -> PathBuf {
    state_dir().join(agent.instance_id(n))
}

/// Hooks write the instance state here (`working`, `blocked`, `done`, `idle`).
pub fn status_file(agent: &Agent, n: u32) -> PathBuf {
    agent_dir(agent, n).join("status")
}

/// What the agent is doing, written by the hooks to `info.json` next to the status file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Info {
    pub task: Option<String>,
    pub activity: Option<String>,
}

/// Reads the instance's `info.json`; a missing or broken file means empty.
// ponytail: read on every draw like `State::of`; cache if it ever shows.
pub fn info(agent: &Agent, n: u32) -> Info {
    read_info(&agent_dir(agent, n).join("info.json"))
}

fn read_info(file: &Path) -> Info {
    let v: serde_json::Value = fs::read_to_string(file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let get = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    Info {
        task: get("task"),
        activity: get("activity"),
    }
}

/// Numbers of the running extra instances (2, 3, …), ascending. Excludes instance 1.
pub fn extra_instances(cfg: &Config, agent: &Agent, running: &HashSet<String>) -> Vec<u32> {
    let prefix = format!("{}~", cfg.session_name(agent));
    let mut v: Vec<u32> = running
        .iter()
        .filter_map(|s| s.strip_prefix(&prefix)?.parse().ok())
        .filter(|&n| n >= 2)
        .collect();
    v.sort_unstable();
    v
}

/// Starts instance `n` of the agent in its own tmux session. Returns the session name.
pub fn start(cfg: &Config, agent: &Agent, n: u32) -> Result<String> {
    let session = cfg.instance_session(agent, n);
    if tmux::has_session(&session) {
        bail!("'{}' is already running ({session})", agent.instance_id(n));
    }
    let cmd = prepare(cfg, agent, n)?;
    tmux::new_session(&session, &agent.dir, &cmd)?;
    Ok(session)
}

/// New instance with the lowest free number (from 2). Returns the number and the session.
pub fn spawn(cfg: &Config, agent: &Agent) -> Result<(u32, String)> {
    let n = (2..)
        .find(|&n| !tmux::has_session(&cfg.instance_session(agent, n)))
        .expect("a free number exists");
    Ok((n, start(cfg, agent, n)?))
}

/// Stops the instance's tmux session (leaves any separate editor session alone).
pub fn stop(cfg: &Config, agent: &Agent, n: u32) -> Result<()> {
    let session = cfg.instance_session(agent, n);
    if !tmux::has_session(&session) {
        bail!("'{}' is not running", agent.instance_id(n));
    }
    tmux::kill_session(&session)
}

/// Stops all running instances of the agent (the 1st and the ~N ones); not an error if none is running.
pub fn stop_all(cfg: &Config, agent: &Agent) -> Result<()> {
    let extra = extra_instances(cfg, agent, &tmux::sessions());
    for n in std::iter::once(1).chain(extra) {
        if tmux::has_session(&cfg.instance_session(agent, n)) {
            stop(cfg, agent, n)?;
        }
    }
    Ok(())
}

/// Generates the instance's files in the state dir and returns the full command (program + arguments).
pub fn prepare(cfg: &Config, agent: &Agent, n: u32) -> Result<Vec<String>> {
    prepare_in(cfg, agent, n, &agent_dir(agent, n))
}

pub fn prepare_in(cfg: &Config, agent: &Agent, n: u32, dir: &Path) -> Result<Vec<String>> {
    if !agent.is_valid() {
        bail!(
            "agent '{}' is invalid: {}",
            agent.name,
            agent.errors.join("; ")
        );
    }
    fs::create_dir_all(dir).with_context(|| format!("cannot create: {}", dir.display()))?;

    let mut cmd: Vec<String> = if cfg.headroom {
        ["headroom", "wrap", "claude", "--"]
            .map(String::from)
            .into()
    } else {
        vec![cfg.settings.claude_bin.clone()]
    };

    let _ = fs::remove_file(dir.join("status")); // don't show stale state
    let _ = fs::remove_file(dir.join("info.json")); // nor a stale task
    let _ = fs::remove_file(dir.join("clock.json")); // nor a stale time-tracking state
    let _ = fs::remove_file(dir.join("usage.json")); // nor a stale transcript offset
    cmd.push("--settings".into());
    cmd.push(write_settings(dir)?.display().to_string());

    if let Some(role) = agent.role_text()?
        && !role.is_empty()
    {
        cmd.push("--append-system-prompt".into());
        cmd.push(role);
    }

    // MCP: always generate mcp.json, so in strict mode an empty list = no MCP.
    let mcp_path = write_mcp_json(agent, dir)?;
    if !agent.mcp.is_empty() || agent.strict_mcp {
        // `=` form, because --mcp-config would swallow multiple values.
        cmd.push(format!("--mcp-config={}", mcp_path.display()));
    }
    if agent.strict_mcp {
        cmd.push("--strict-mcp-config".into());
    }

    if let Some(plugin) = write_plugin_dir(agent, dir)? {
        cmd.push("--plugin-dir".into());
        cmd.push(plugin.display().to_string());
    }

    if let Some(m) = &agent.model {
        cmd.push("--model".into());
        cmd.push(m.clone());
    }
    if let Some(p) = &agent.permission_mode {
        cmd.push("--permission-mode".into());
        cmd.push(p.clone());
    }
    for d in &agent.extra_dirs {
        cmd.push("--add-dir".into());
        cmd.push(d.display().to_string());
    }
    cmd.push("-n".into());
    cmd.push(agent.instance_id(n));
    cmd.extend(agent.extra_args.iter().cloned());
    if let Some(p) = &agent.prompt {
        // `--`: so a prompt starting with `-` is not parsed as a flag.
        cmd.push("--".into());
        cmd.push(p.clone());
    }
    Ok(cmd)
}

/// Claude Code settings with the status hooks (loaded alongside the user's own hooks).
fn write_settings(dir: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe()
        .context("cannot determine the agenthome path")?
        .display()
        .to_string();
    // Linux reports `<path> (deleted)` when a rebuild replaced the running binary; the new one is at `<path>`.
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
    let command = format!(
        "{} hook {}",
        sh_quote(exe),
        sh_quote(&dir.join("status").display().to_string())
    );
    let hook = json!([{ "hooks": [{ "type": "command", "command": command }] }]);
    let events = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Notification",
        "Stop",
        "SessionEnd",
    ];
    let hooks: serde_json::Map<_, _> = events
        .iter()
        .map(|e| (e.to_string(), hook.clone()))
        .collect();
    let path = dir.join("settings.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(
            &json!({ "hooks": hooks, "permissions": { "allow": ["Bash(agenthome task:*)"] } }),
        )?,
    )
    .with_context(|| format!("not writable: {}", path.display()))?;
    Ok(path)
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// New state based on the hook event (stdin JSON); `None`: keep the old one.
// ponytail: no Stop event on an Esc interrupt, so it stays "working" until the next prompt.
fn hook_state(input: &serde_json::Value) -> Option<&'static str> {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("");
    match field("hook_event_name") {
        "SessionStart" => Some("idle"),
        "UserPromptSubmit" | "PostToolUse" => Some("working"),
        "PreToolUse" if field("tool_name") == "AskUserQuestion" => Some("blocked"),
        "PreToolUse" => Some("working"),
        "Notification" => match field("notification_type") {
            "permission_prompt" | "elicitation_dialog" => Some("blocked"),
            "" if field("message").contains("permission") => Some("blocked"),
            _ => None,
        },
        "Stop" => Some("done"),
        _ => None,
    }
}

/// State written to `clock.json` for a hook event: the status state, or `stopped` on `SessionEnd`.
fn clock_state(input: &serde_json::Value) -> Option<&'static str> {
    match input.get("hook_event_name").and_then(|v| v.as_str()) {
        Some("SessionEnd") => Some("stopped"),
        _ => hook_state(input),
    }
}

/// Reads `clock.json` (`{"state", "ts"}`); missing or broken: `None`.
fn read_clock(file: &Path) -> Option<(String, i64)> {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(file).ok()?).ok()?;
    Some((
        v.get("state")?.as_str()?.to_string(),
        v.get("ts")?.as_i64()?,
    ))
}

/// Moves the clock to `new` (no new state: the previous one stays; neither: nothing is written)
/// at `now` and returns the previous `(state, ts)`.
fn advance_clock(file: &Path, new: Option<&str>, now: i64) -> Option<(String, i64)> {
    let prev = read_clock(file);
    if let Some(state) = new.or(prev.as_ref().map(|(s, _)| s.as_str())) {
        let _ = fs::write(file, json!({"state": state, "ts": now}).to_string());
    }
    prev
}

/// Change of one `info.json` field.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    Keep,
    Set(String),
    Clear,
}

/// Change of the `info.json` fields caused by a hook event.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InfoUpdate {
    task: Change,
    activity: Change,
}

/// First line of `s` that is not blank, trimmed and cut to `max` chars (`…` if cut).
fn first_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() > max {
        let cut: String = line.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    } else {
        line.to_string()
    }
}

/// Task / activity change based on the hook event (stdin JSON).
fn hook_info(input: &serde_json::Value) -> InfoUpdate {
    let s = |v: &serde_json::Value, k: &str| {
        v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
    };
    let keep = InfoUpdate {
        task: Change::Keep,
        activity: Change::Keep,
    };
    match s(input, "hook_event_name").as_str() {
        "UserPromptSubmit" => InfoUpdate {
            task: match first_line(&s(input, "prompt"), 120) {
                t if t.is_empty() => Change::Keep,
                t => Change::Set(t),
            },
            activity: Change::Clear,
        },
        "Stop" => InfoUpdate {
            activity: Change::Clear,
            ..keep
        },
        "PreToolUse" => {
            let tool = s(input, "tool_name");
            let ti = input.get("tool_input").cloned().unwrap_or_default();
            let text = if tool == "TodoWrite" {
                let todos = ti.get("todos").and_then(|t| t.as_array());
                let cur = todos
                    .into_iter()
                    .flatten()
                    .find(|t| t.get("status").and_then(|x| x.as_str()) == Some("in_progress"));
                match cur {
                    Some(t) => {
                        let a = s(t, "activeForm");
                        if a.is_empty() { s(t, "content") } else { a }
                    }
                    None => return keep,
                }
            } else {
                let base = |p: String| p.rsplit('/').next().unwrap_or("").to_string();
                match tool.as_str() {
                    "Bash" => format!("Bash: {}", first_line(&s(&ti, "command"), 80)),
                    "Edit" | "Write" | "Read" | "MultiEdit" | "NotebookEdit" => {
                        let p = if tool == "NotebookEdit" {
                            "notebook_path"
                        } else {
                            "file_path"
                        };
                        format!("{tool} {}", base(s(&ti, p)))
                    }
                    "Grep" | "Glob" => format!("{tool} {}", s(&ti, "pattern")),
                    "WebFetch" => format!("WebFetch {}", s(&ti, "url")),
                    "Task" | "Agent" => format!("Agent: {}", s(&ti, "description")),
                    _ => tool.clone(),
                }
            };
            let text = first_line(&text, 80);
            if text.is_empty() {
                return keep;
            }
            InfoUpdate {
                activity: Change::Set(text),
                ..keep
            }
        }
        _ => keep,
    }
}

/// Applies the update to the `info.json` at `file`.
fn write_info(file: &Path, u: InfoUpdate) {
    if u.task == Change::Keep && u.activity == Change::Keep {
        return;
    }
    let old = read_info(file);
    let pick = |c: Change, old: Option<String>| match c {
        Change::Keep => old,
        Change::Set(s) => Some(s),
        Change::Clear => None,
    };
    let new = json!({
        "task": pick(u.task, old.task).unwrap_or_default(),
        "activity": pick(u.activity, old.activity).unwrap_or_default(),
    });
    let _ = fs::write(file, new.to_string());
}

/// `agenthome hook <file>`: entry point of the Claude Code hook. Never fails, so it doesn't disturb the agent.
/// `<file>` is the status file; `info.json` and `clock.json` are written next to it.
pub fn hook(file: &Path) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&input) else {
        return;
    };
    if let Some(state) = hook_state(&v) {
        let _ = fs::write(file, state);
    }
    write_info(&file.with_file_name("info.json"), hook_info(&v));
    let now = crate::tasks::now();
    let prev = advance_clock(&file.with_file_name("clock.json"), clock_state(&v), now);
    if let Some((state, ts)) = prev
        && let Some(id) = agent_id_of(file)
    {
        crate::tasks::accrue_file(&crate::tasks::default_path(), &id, &state, ts, now);
    }
    if let Some(tp) = v.get("transcript_path").and_then(|p| p.as_str())
        && let Some(id) = agent_id_of(file)
    {
        let entries = read_usage(&file.with_file_name("usage.json"), Path::new(tp));
        crate::tasks::accrue_tokens_file(&crate::tasks::default_path(), &id, &entries);
    }
    let event = v
        .get("hook_event_name")
        .and_then(|e| e.as_str())
        .unwrap_or("");
    if let Some(id) = agent_id_of(file)
        && matches!(event, "UserPromptSubmit" | "PostToolUse")
        && let Some(out) = crate::tasks::deliver(&crate::tasks::default_path(), &id, event)
    {
        println!("{out}");
    }
}

/// New transcript entries since the offset kept in `usage.json` (`{"path", "offset"}`); the offset
/// restarts at 0 for another transcript, and is saved after reading. Errors: nothing measured.
fn read_usage(state: &Path, transcript: &Path) -> Vec<crate::tasks::UsageEntry> {
    let saved = fs::read_to_string(state)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let offset = saved
        .as_ref()
        .filter(|s| s["path"].as_str().map(Path::new) == Some(transcript))
        .and_then(|s| s["offset"].as_u64())
        .unwrap_or(0);
    let (text, new) = crate::tasks::read_new_lines(transcript, offset);
    if saved.is_none() || new != offset || text.is_empty() {
        let _ = fs::write(
            state,
            json!({"path": transcript.to_string_lossy(), "offset": new}).to_string(),
        );
    }
    crate::tasks::parse_usage(&text)
}

/// Agent id from the status file path (`state_dir()/<instance_id>/status`).
fn agent_id_of(file: &Path) -> Option<String> {
    let rel = file.parent()?.strip_prefix(state_dir()).ok()?;
    Some(rel.to_str()?.to_string())
}

fn write_mcp_json(agent: &Agent, dir: &Path) -> Result<PathBuf> {
    let path = dir.join("mcp.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({ "mcpServers": agent.mcp_servers }))?,
    )
    .with_context(|| format!("not writable: {}", path.display()))?;
    Ok(path)
}

/// Temporary plugin dir with symlinks to the selected skills. Without skills it deletes it and returns `None`.
fn write_plugin_dir(agent: &Agent, dir: &Path) -> Result<Option<PathBuf>> {
    let plugin = dir.join("plugin");
    if plugin.exists() {
        fs::remove_dir_all(&plugin)
            .with_context(|| format!("cannot delete: {}", plugin.display()))?;
    }
    if agent.skills.is_empty() {
        return Ok(None);
    }
    let manifest_dir = plugin.join(".claude-plugin");
    let skills_dir = plugin.join("skills");
    fs::create_dir_all(&manifest_dir)?;
    fs::create_dir_all(&skills_dir)?;
    fs::write(
        manifest_dir.join("plugin.json"),
        serde_json::to_string_pretty(&json!({
            "name": format!("agenthome-{}", agent.name),
            "description": format!("AgentHome skillek a(z) '{}' agenthez", agent.name),
        }))?,
    )?;
    for (s, target) in &agent.skill_dirs {
        let target = target.canonicalize().unwrap_or_else(|_| target.clone());
        symlink(&target, &skills_dir.join(s))
            .with_context(|| format!("symlink error: {}", target.display()))?;
    }
    Ok(Some(plugin))
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("only Linux / macOS supported"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::write;

    #[test]
    fn builds_command_and_files() {
        let base = std::env::temp_dir().join(format!("agenthome-test-{}", std::process::id()));
        write(&base.join("skills/rev/SKILL.md"), "---\nname: rev\n---\n");
        write(
            &base.join("projects.toml"),
            "[[project]]\nname = \"p\"\nfile = \"p.toml\"\n",
        );
        write(
            &base.join("p.toml"),
            "[[repo]]\nname = \"r\"\npath = \".\"\n",
        );
        write(
            &base.join("agents.toml"),
            r#"
[[type]]
name = "be"
role = "You are a \"quoted\"\ndeveloper."
mcp = ["pg"]
skills = ["rev"]
model = "opus"
extra_args = ["--verbose"]

[mcp.pg]
type = "http"
url = "https://example.com/mcp"

[skills]
rev = "skills/rev"
"#,
        );
        let state_json = base.join("state-agents.json");
        write(
            &state_json,
            r#"[{"name":"be","type":"be","project":"p","repo":"r"}]"#,
        );
        let mut cfg = Config::load_with(&base.join("projects.toml"), &state_json).unwrap();
        let state = base.join("state");
        cfg.headroom = true;
        let hr = prepare_in(&cfg, cfg.agent("p/r/be").unwrap(), 1, &state).unwrap();
        assert_eq!(hr[..5], ["headroom", "wrap", "claude", "--", "--settings"]);
        cfg.headroom = false;
        let a = cfg.agent("p/r/be").unwrap();
        assert!(a.is_valid(), "{:?}", a.errors);
        fs::write(state.join("clock.json"), "{}").unwrap();
        fs::write(state.join("usage.json"), "{}").unwrap();
        let cmd = prepare_in(&cfg, a, 1, &state).unwrap();
        assert!(!state.join("clock.json").exists());
        assert!(!state.join("usage.json").exists());
        assert_eq!(cmd[0], "claude");
        assert_eq!(cmd[1], "--settings");
        assert_eq!(cmd[3], "--append-system-prompt");
        assert!(cmd[4].contains("\"quoted\""));
        assert!(cmd.contains(&"--strict-mcp-config".to_string()));
        assert!(cmd.contains(&"--plugin-dir".to_string()));
        assert!(cmd.contains(&"p/r/be".to_string()));
        assert_eq!(cmd.last().unwrap(), "--verbose");

        let mcp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(state.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["pg"]["url"], "https://example.com/mcp");
        assert!(state.join("plugin/skills/rev/SKILL.md").is_file());
        assert!(state.join("plugin/.claude-plugin/plugin.json").is_file());
        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(state.join("settings.json")).unwrap())
                .unwrap();
        let hook_cmd = settings["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert_eq!(
            settings["permissions"]["allow"][0],
            "Bash(agenthome task:*)"
        );
        assert!(hook_cmd.contains(" hook '") && hook_cmd.ends_with("/status'"));

        // regeneration works too (old symlinks are removed)
        let cmd2 = prepare_in(&cfg, a, 2, &state).unwrap();
        assert!(cmd2.contains(&"p/r/be~2".to_string()));
        let running: HashSet<String> = [
            "agenthome-p-r-be",
            "agenthome-p-r-be~3",
            "agenthome-p-r-be~2",
            "agenthome-p-r-bex~4",
        ]
        .map(String::from)
        .into();
        assert_eq!(extra_instances(&cfg, a, &running), vec![2, 3]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn wakes_only_idle_or_done() {
        use State::*;
        for (st, w) in [
            (Idle, true),
            (Done, true),
            (Working, false),
            (Blocked, false),
            (Stopped, false),
            (Invalid, false),
        ] {
            assert_eq!(st.should_wake(), w, "{st:?}");
        }
    }

    #[test]
    fn agent_id_from_status_path() {
        let f = state_dir().join("p/r/dev/status");
        assert_eq!(agent_id_of(&f).as_deref(), Some("p/r/dev"));
        assert_eq!(agent_id_of(Path::new("/elsewhere/status")), None);
    }

    #[test]
    fn maps_hook_events() {
        let st = |v: serde_json::Value| hook_state(&v);
        assert_eq!(st(json!({"hook_event_name": "SessionStart"})), Some("idle"));
        assert_eq!(
            st(json!({"hook_event_name": "UserPromptSubmit"})),
            Some("working")
        );
        assert_eq!(
            st(json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"})),
            Some("working")
        );
        assert_eq!(
            st(json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion"})),
            Some("blocked")
        );
        assert_eq!(
            st(
                json!({"hook_event_name": "Notification", "notification_type": "permission_prompt"})
            ),
            Some("blocked")
        );
        assert_eq!(
            st(json!({"hook_event_name": "Notification", "notification_type": "idle_prompt"})),
            None
        );
        assert_eq!(
            st(
                json!({"hook_event_name": "Notification", "message": "Claude needs your permission to use Bash"})
            ),
            Some("blocked")
        );
        assert_eq!(st(json!({"hook_event_name": "Stop"})), Some("done"));
        assert_eq!(st(json!({"hook_event_name": "SessionEnd"})), None);
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn clock_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("agenthome-clock-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("clock.json");
        let _ = fs::remove_file(&f);
        assert_eq!(read_clock(&f), None);
        // missing clock: nothing before, the new state is written
        assert_eq!(advance_clock(&f, Some("working"), 100), None);
        assert_eq!(read_clock(&f), Some(("working".into(), 100)));
        // no new state: the previous stays, the ts moves
        assert_eq!(advance_clock(&f, None, 160), Some(("working".into(), 100)));
        assert_eq!(read_clock(&f), Some(("working".into(), 160)));
        assert_eq!(
            advance_clock(&f, Some("blocked"), 200),
            Some(("working".into(), 160))
        );
        assert_eq!(read_clock(&f), Some(("blocked".into(), 200)));
        // broken file counts as missing
        fs::write(&f, "garbage").unwrap();
        assert_eq!(advance_clock(&f, None, 300), None);
        assert_eq!(read_clock(&f), None);
        // SessionEnd -> stopped
        assert_eq!(
            clock_state(&json!({"hook_event_name": "SessionEnd"})),
            Some("stopped")
        );
        assert_eq!(
            clock_state(&json!({"hook_event_name": "Stop"})),
            Some("done")
        );
        assert_eq!(clock_state(&json!({"hook_event_name": "Other"})), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maps_hook_info() {
        use Change::*;
        let set = |s: &str| Set(s.to_string());
        let pre = |tool: &str, ti: serde_json::Value| {
            hook_info(
                &json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": ti}),
            )
        };
        let u = hook_info(
            &json!({"hook_event_name": "UserPromptSubmit", "prompt": "\n  fix the bug  \nmore"}),
        );
        assert_eq!((u.task, u.activity), (set("fix the bug"), Clear));
        let long = "é".repeat(200);
        let u = hook_info(&json!({"hook_event_name": "UserPromptSubmit", "prompt": long}));
        let Set(t) = u.task else { panic!() };
        assert_eq!(t.chars().count(), 120);
        assert!(t.ends_with('…'));

        let u = pre("Bash", json!({"command": "cargo test\nfoo"}));
        assert_eq!((u.task, u.activity), (Keep, set("Bash: cargo test")));
        assert_eq!(
            pre("Edit", json!({"file_path": "/a/b/c.rs"})).activity,
            set("Edit c.rs")
        );
        assert_eq!(
            pre("Grep", json!({"pattern": "foo"})).activity,
            set("Grep foo")
        );
        assert_eq!(
            pre("Task", json!({"description": "look"})).activity,
            set("Agent: look")
        );
        assert_eq!(pre("Mystery", json!({})).activity, set("Mystery"));
        let todos = json!({"todos": [
            {"content": "A", "status": "completed"},
            {"content": "Do B", "activeForm": "Doing B", "status": "in_progress"}]});
        assert_eq!(pre("TodoWrite", todos).activity, set("Doing B"));
        let none = json!({"todos": [{"content": "A", "status": "pending"}]});
        assert_eq!(pre("TodoWrite", none).activity, Keep);

        let u = hook_info(&json!({"hook_event_name": "Stop"}));
        assert_eq!((u.task, u.activity), (Keep, Clear));
        let u = hook_info(&json!({"hook_event_name": "PostToolUse"}));
        assert_eq!((u.task, u.activity), (Keep, Keep));
    }

    #[test]
    fn writes_info_file() {
        let f = std::env::temp_dir().join(format!("agenthome-info-{}.json", std::process::id()));
        write_info(
            &f,
            hook_info(&json!({"hook_event_name": "UserPromptSubmit", "prompt": "t"})),
        );
        write_info(
            &f,
            hook_info(
                &json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {"file_path": "x/y"}}),
            ),
        );
        let i = read_info(&f);
        assert_eq!(
            (i.task.as_deref(), i.activity.as_deref()),
            (Some("t"), Some("Read y"))
        );
        write_info(&f, hook_info(&json!({"hook_event_name": "Stop"})));
        assert_eq!(read_info(&f).activity, None);
        let _ = fs::remove_file(&f);
        assert_eq!(read_info(&f), Info::default());
    }

    #[test]
    fn usage_state_roundtrip() {
        let dir = std::env::temp_dir().join(format!("agenthome-usage-st-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (st, a, b) = (
            dir.join("usage.json"),
            dir.join("a.jsonl"),
            dir.join("b.jsonl"),
        );
        let line = |id: &str| {
            format!(
                "{{\"timestamp\":\"2026-12-05T10:00:00Z\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"output_tokens\":1}}}}}}\n"
            )
        };
        fs::write(&a, line("m1") + &line("m2") + "{\"half").unwrap();
        assert_eq!(read_usage(&st, &a).len(), 2);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&st).unwrap()).unwrap();
        assert_eq!(saved["offset"], (line("m1").len() * 2) as u64);
        // nothing new: nothing counted again
        assert!(read_usage(&st, &a).is_empty());
        fs::write(&a, line("m1") + &line("m2") + &line("m3")).unwrap();
        let v = read_usage(&st, &a);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].id, "m3");
        // another transcript starts at 0
        fs::write(&b, line("n1")).unwrap();
        assert_eq!(read_usage(&st, &b).len(), 1);
        // prepare cleanup is by file name: usage.json is the one the hook writes
        assert_eq!(st.file_name().unwrap(), "usage.json");
        let _ = fs::remove_dir_all(&dir);
    }
}
