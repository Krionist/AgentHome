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

/// Numbers of the extra instances (2, 3, …), ascending, excluding instance 1: the running ones,
/// plus the stopped ones that have a saved session. Which ones are running: `running`.
pub fn extra_instances(cfg: &Config, agent: &Agent, running: &HashSet<String>) -> Vec<u32> {
    extra_instances_in(cfg, agent, running, &state_dir())
}

fn extra_instances_in(
    cfg: &Config,
    agent: &Agent,
    running: &HashSet<String>,
    root: &Path,
) -> Vec<u32> {
    let prefix = format!("{}~", cfg.session_name(agent));
    let mut v: Vec<u32> = running
        .iter()
        .filter_map(|s| s.strip_prefix(&prefix)?.parse().ok())
        .filter(|&n| n >= 2)
        .collect();
    v.extend(instance_dirs_in(root, &agent.id, true));
    v.sort_unstable();
    v.dedup();
    v
}

/// Numbers N (>= 2) of the `<name>~N` state dirs next to the agent's own dir (`root/<id>`);
/// `only_saved`: only those with a `session.json`. Ascending.
fn instance_dirs_in(root: &Path, id: &str, only_saved: bool) -> Vec<u32> {
    let own = root.join(id);
    let (Some(parent), Some(name)) = (own.parent(), own.file_name().and_then(|n| n.to_str()))
    else {
        return Vec::new();
    };
    let prefix = format!("{name}~");
    let mut v: Vec<u32> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !only_saved || e.path().join("session.json").is_file())
        .filter_map(|e| e.file_name().to_str()?.strip_prefix(&prefix)?.parse().ok())
        .filter(|&n| n >= 2)
        .collect();
    v.sort_unstable();
    v
}

/// The Claude Code session of an instance, saved by the hooks in `session.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSession {
    pub session_id: String,
    pub transcript_path: Option<String>,
}

/// New `session.json` content for a hook event; `None`: nothing to write (no session id, or no change).
/// A missing `transcript_path` keeps the old one when the session id is the same.
fn session_update(prev: Option<SavedSession>, input: &serde_json::Value) -> Option<SavedSession> {
    let field = |k: &str| {
        input
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let session_id = field("session_id")?;
    let transcript_path = field("transcript_path").or_else(|| {
        prev.as_ref()
            .filter(|p| p.session_id == session_id)
            .and_then(|p| p.transcript_path.clone())
    });
    let new = SavedSession {
        session_id,
        transcript_path,
    };
    (prev.as_ref() != Some(&new)).then_some(new)
}

fn read_session(file: &Path) -> Option<SavedSession> {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(file).ok()?).ok()?;
    let get = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    Some(SavedSession {
        session_id: get("session_id")?,
        transcript_path: get("transcript_path"),
    })
}

/// Atomic write (temp file + rename); errors are ignored (the hook must not fail).
fn write_session(file: &Path, s: &SavedSession) {
    let mut v = json!({"session_id": s.session_id});
    if let Some(t) = &s.transcript_path {
        v["transcript_path"] = json!(t);
    }
    let tmp = file.with_extension("json.tmp");
    let _ = fs::write(&tmp, v.to_string()).and_then(|_| fs::rename(&tmp, file));
}

/// `~/.claude/projects` (or under `$CLAUDE_CONFIG_DIR`), where Claude Code keeps the transcripts.
fn claude_projects() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .unwrap_or_default()
        .join("projects")
}

/// Whether the session can be resumed: its transcript exists (`transcript_path`, or without one
/// `<projects>/*/<session_id>.jsonl`).
pub fn resumable(s: &SavedSession) -> bool {
    resumable_in(s, &claude_projects())
}

fn resumable_in(s: &SavedSession, projects: &Path) -> bool {
    if let Some(t) = &s.transcript_path {
        return Path::new(t).is_file();
    }
    // The id becomes a file name: no path tricks.
    if s.session_id.is_empty() || s.session_id.contains(['/', '\\', '.']) {
        return false;
    }
    let file = format!("{}.jsonl", s.session_id);
    fs::read_dir(projects)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().join(&file).is_file())
}

/// The instance's saved session, if it can be resumed.
pub fn resumable_session(agent: &Agent, n: u32) -> Option<SavedSession> {
    read_session(&agent_dir(agent, n).join("session.json")).filter(resumable)
}

/// `agenthome list --json`: every agent instance (first + running extras) with its project, state,
/// task and activity, plus the open tasks assigned to it (`tasks`: id, title, status), for scripts
/// such as the Omarchy bar widget.
pub fn agents_json(
    cfg: &Config,
    running: &HashSet<String>,
    tasks: &[crate::tasks::Task],
) -> serde_json::Value {
    let mut v = Vec::new();
    for p in &cfg.projects {
        for a in p
            .agents
            .iter()
            .chain(p.repos.iter().flat_map(|r| &r.agents))
        {
            for n in std::iter::once(1).chain(extra_instances(cfg, a, running)) {
                let i = info(a, n);
                let open: Vec<_> = tasks
                    .iter()
                    .filter(|t| {
                        n == 1
                            && t.assignee.as_deref() == Some(a.id.as_str())
                            && !t.archived
                            && t.status != crate::tasks::Status::Done
                    })
                    .map(|t| serde_json::json!({"id": t.id, "title": t.title, "status": t.status.label()}))
                    .collect();
                v.push(serde_json::json!({
                    "tasks": open,
                    "id": a.instance_id(n),
                    "project": p.name,
                    "state": State::of(cfg, a, n, running).label(),
                    "task": i.task,
                    "activity": i.activity,
                    "dir": crate::config::pretty(&a.dir),
                }));
            }
        }
    }
    serde_json::json!({ "agents": v })
}

/// State label for lists (CLI, MCP): `stopped` becomes `stopped (resumable)` with a resumable session.
pub fn state_text(cfg: &Config, agent: &Agent, n: u32, running: &HashSet<String>) -> String {
    let st = State::of(cfg, agent, n, running);
    if st == State::Stopped && resumable_session(agent, n).is_some() {
        format!("{} (resumable)", st.label())
    } else {
        st.label().to_string()
    }
}

/// The session part of the command: `--resume <id>` when resuming (then the prompt only if the
/// caller gave it explicitly: a stored first prompt is already in the conversation), otherwise
/// the first prompt as usual.
fn session_args(resume: Option<&str>, prompt: Option<&str>, prompt_is_task: bool) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(id) = resume {
        v.extend(["--resume".to_string(), id.to_string()]);
    }
    if let Some(p) = prompt.filter(|_| resume.is_none() || prompt_is_task) {
        // `--`: so a prompt starting with `-` is not parsed as a flag.
        v.extend(["--".to_string(), p.to_string()]);
    }
    v
}

/// Files AgentHome writes into an instance's state dir (the plugin dir is handled separately).
const OWN_FILES: [&str; 8] = [
    "status",
    "info.json",
    "clock.json",
    "usage.json",
    "session.json",
    "session.json.tmp",
    "settings.json",
    "mcp.json",
];

/// Deletes the files AgentHome created in the state dir, then the dir if it is empty.
// ponytail: never `remove_dir_all` on the dir: a project-level agent `p/a` and a repo `a` clash, so
// `state/p/a/` can also be the parent of other agents' dirs; those keep their files and the dir.
fn clean_dir(dir: &Path) {
    for f in OWN_FILES {
        let _ = fs::remove_file(dir.join(f));
    }
    let plugin = dir.join("plugin");
    if plugin.join(".claude-plugin").is_dir() {
        let _ = fs::remove_dir_all(plugin); // symlinks are removed, not followed
    }
    let _ = fs::remove_dir(dir);
}

/// Forgets an instance's saved session and state files (a stopped instance's row disappears).
pub fn forget_instance(agent: &Agent, n: u32) {
    clean_dir(&agent_dir(agent, n));
}

/// State cleanup for a deleted agent: its own dir and its `~N` instance dirs.
pub fn clean_agent(agent: &Agent) {
    clean_agent_in(&state_dir(), agent);
}

fn clean_agent_in(root: &Path, agent: &Agent) {
    for n in instance_dirs_in(root, &agent.id, false) {
        clean_dir(&root.join(agent.instance_id(n)));
    }
    clean_dir(&root.join(&agent.id));
}

/// Starts instance `n` of the agent in its own tmux session. Returns the session name.
pub fn start(cfg: &Config, agent: &Agent, n: u32) -> Result<String> {
    start_with(cfg, agent, n, false)
}

/// Like `start`, but forgets the saved session: a fresh conversation.
pub fn start_fresh(cfg: &Config, agent: &Agent, n: u32) -> Result<String> {
    start_with(cfg, agent, n, true)
}

fn start_with(cfg: &Config, agent: &Agent, n: u32, fresh: bool) -> Result<String> {
    let session = cfg.instance_session(agent, n);
    if tmux::has_session(&session) {
        bail!("'{}' is already running ({session})", agent.instance_id(n));
    }
    let cmd = prepare(cfg, agent, n, fresh)?;
    tmux::new_session(&session, &agent.dir, &cmd)?;
    Ok(session)
}

/// New instance with the lowest free number (from 2; not running, no saved session): always a
/// fresh conversation. Returns the number and the session.
pub fn spawn(cfg: &Config, agent: &Agent) -> Result<(u32, String)> {
    let saved = instance_dirs_in(&state_dir(), &agent.id, true);
    let n = (2..)
        .find(|&n| !saved.contains(&n) && !tmux::has_session(&cfg.instance_session(agent, n)))
        .expect("a free number exists");
    Ok((n, start_fresh(cfg, agent, n)?))
}

/// Stops the instance's tmux session (leaves any separate editor session alone).
pub fn stop(cfg: &Config, agent: &Agent, n: u32) -> Result<()> {
    let session = cfg.instance_session(agent, n);
    if !tmux::has_session(&session) {
        bail!("'{}' is not running", agent.instance_id(n));
    }
    tmux::kill_session(&session)
}

/// Whether the instance waits for input and its status file (rewritten on every hook event) is at
/// least `limit` old.
pub fn idle_expired(
    state: State,
    last: Option<std::time::SystemTime>,
    limit: std::time::Duration,
) -> bool {
    state.should_wake()
        && last
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= limit)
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
/// `fresh`: forget the saved session (otherwise a resumable one is resumed).
pub fn prepare(cfg: &Config, agent: &Agent, n: u32, fresh: bool) -> Result<Vec<String>> {
    prepare_in(cfg, agent, n, &agent_dir(agent, n), fresh)
}

pub fn prepare_in(
    cfg: &Config,
    agent: &Agent,
    n: u32,
    dir: &Path,
    fresh: bool,
) -> Result<Vec<String>> {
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
    // session.json is NOT cleaned: it must survive restarts (that is what makes resuming possible).
    if fresh {
        let _ = fs::remove_file(dir.join("session.json"));
    }
    let resume = read_session(&dir.join("session.json")).filter(resumable);
    cmd.push("--settings".into());
    cmd.push(write_settings(dir)?.display().to_string());

    let role = agent.role_text()?.unwrap_or_default();
    let chans = channel_prompt(&agent.instance_id(n));
    cmd.push("--append-system-prompt".into());
    cmd.push(if role.is_empty() {
        chans
    } else {
        format!("{role}\n\n{chans}")
    });

    // MCP: always generate mcp.json (it always has the channel server).
    let mcp_path = write_mcp_json(cfg, agent, n, dir)?;
    // `=` form, because --mcp-config would swallow multiple values.
    cmd.push(format!("--mcp-config={}", mcp_path.display()));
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
    cmd.extend(session_args(
        resume.as_ref().map(|s| s.session_id.as_str()),
        agent.prompt.as_deref(),
        agent.prompt_is_task,
    ));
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
            &json!({ "hooks": hooks, "permissions": { "allow": ["Bash(agenthome task:*)", "mcp__agenthome-channel"] } }),
        )?,
    )
    .with_context(|| format!("not writable: {}", path.display()))?;
    Ok(path)
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// New state based on the hook event (stdin JSON); `None`: keep the old one.
// No Stop event on an Esc interrupt: `clear_interrupts` (run by the TUI) catches that from the transcript.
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

/// Desktop notification text when the agent just became blocked or done; `None` otherwise
/// (also when the state didn't change, so a permission prompt after `AskUserQuestion` stays one notice).
fn notice(old: &str, new: &str, input: &serde_json::Value) -> Option<String> {
    if old == new {
        return None;
    }
    let s = |k: &str| input.get(k).and_then(|x| x.as_str()).unwrap_or("");
    let (prefix, detail) = match new {
        "blocked" => {
            let q = input
                .pointer("/tool_input/questions/0/question")
                .and_then(|x| x.as_str())
                .unwrap_or_else(|| s("message"));
            ("Waiting for you", q)
        }
        "done" => ("Done", s("last_assistant_message")),
        _ => return None,
    };
    let detail = first_line(detail, 160);
    Some(if detail.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}: {detail}")
    })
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

/// Claude Code fires no hook on an Esc interrupt, so a `working` status would stick. Every status
/// file under the state dir that says `working` becomes `idle` when the transcript changed after it
/// and its last message is the interrupt marker. Errors are ignored.
pub fn clear_interrupts() {
    for status in status_files(&state_dir(), 4) {
        if !fs::read_to_string(&status).is_ok_and(|s| s == "working") {
            continue;
        }
        let transcript = read_session(&status.with_file_name("session.json"))
            .and_then(|s| s.transcript_path)
            .map(PathBuf::from);
        let mtime = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
        if let Some(t) = transcript
            && mtime(&t) > mtime(&status)
            && ends_interrupted(&t)
        {
            let _ = fs::write(&status, "idle");
        }
    }
}

/// `status` files under `dir`, at most `depth` levels down.
fn status_files(dir: &Path, depth: u32) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && depth > 0 {
            out.extend(status_files(&p, depth - 1));
        } else if e.file_name() == "status" {
            out.push(p);
        }
    }
    out
}

/// Whether the last user/assistant message in the transcript is Claude Code's
/// `[Request interrupted by user…]` marker.
// ponytail: only the last 1 MB is read; huge trailing entries hide the marker (status stays working).
fn ends_interrupted(transcript: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    const TAIL: u64 = 1 << 20;
    let Ok(mut f) = fs::File::open(transcript) else {
        return false;
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(TAIL)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    last_message_interrupted(&String::from_utf8_lossy(&buf))
}

fn last_message_interrupted(text: &str) -> bool {
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("user") => {}
            Some("assistant") => return false,
            _ => continue,
        }
        let content = &v["message"]["content"];
        let texts: Vec<&str> = match content.as_array() {
            Some(a) => a.iter().filter_map(|b| b["text"].as_str()).collect(),
            None => content.as_str().into_iter().collect(),
        };
        return texts
            .iter()
            .any(|t| t.starts_with("[Request interrupted by user"));
    }
    false
}

/// `agenthome hook <file>`: entry point of the Claude Code hook. Never fails, so it doesn't disturb the agent.
/// `<file>` is the status file; `info.json`, `clock.json` and `session.json` are written next to it.
pub fn hook(file: &Path) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&input) else {
        return;
    };
    if let Some(state) = hook_state(&v) {
        let old = fs::read_to_string(file).unwrap_or_default();
        let _ = fs::write(file, state);
        if let Some(body) = notice(old.trim(), state, &v) {
            let who = agent_id_of(file).unwrap_or_else(|| "agent".into());
            // Spawned, not waited on: without a notification daemon notify-send can hang on D-Bus.
            let _ = std::process::Command::new("notify-send")
                .args(["--app-name=AgentHome", &format!("AgentHome: {who}"), &body])
                .spawn();
        }
    }
    write_info(&file.with_file_name("info.json"), hook_info(&v));
    // Not on SessionEnd: after a forced restart it could bring back a session that was just forgotten.
    if v.get("hook_event_name").and_then(|e| e.as_str()) != Some("SessionEnd") {
        let sf = file.with_file_name("session.json");
        if let Some(new) = session_update(read_session(&sf), &v) {
            write_session(&sf, &new);
        }
    }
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
        && let Some(out) = hook_context(&id, event)
    {
        println!("{out}");
    }
    // Stopped with a task still open: block the stop once (`stop_hook_active` is set on the retry).
    if event == "Stop"
        && v["stop_hook_active"] != true
        && let Some(id) = agent_id_of(file)
        && let Some(r) = stop_block(&id)
    {
        println!("{r}");
    }
}

fn stop_block(id: &str) -> Option<String> {
    let all = crate::tasks::load(&crate::tasks::default_path()).ok()?;
    let reason = crate::tasks::stop_reminder(&all, id)?;
    Some(json!({"decision": "block", "reason": reason}).to_string())
}

/// The hook's one JSON output: undelivered tasks (`UserPromptSubmit`/`PostToolUse`, 1st instance) and
/// channel news (also at `SessionStart`), joined into one `additionalContext`.
fn hook_context(id: &str, event: &str) -> Option<String> {
    if !matches!(event, "UserPromptSubmit" | "PostToolUse" | "SessionStart") {
        return None;
    }
    let path = crate::tasks::default_path();
    let mut parts = Vec::new();
    if event != "SessionStart"
        && let Some(t) = crate::tasks::deliver(&path, id)
    {
        parts.push(t);
    }
    let all = crate::tasks::load(&path).unwrap_or_default();
    parts.extend(crate::channel::hook_text(id, &all));
    (!parts.is_empty()).then(|| {
        json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": parts.join("\n\n---\n\n")}})
            .to_string()
    })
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

/// Appended to the role: who the agent is and how the channels work.
fn channel_prompt(id: &str) -> String {
    let home = crate::channel::home(id);
    format!(
        "AgentHome: you are the agent `{id}`. You can talk to the other agents through channels (the \
         agenthome-channel MCP tools): #{project} (the project), #{home} (your own; the default), #global (every agent of every project; use it \
         only for things that concern other projects, and use full ids like `@project/repo/name` there), and one \
         `task-<id>` channel per task assigned to you. When you finish a task, post a short note to the \
         relevant channel with channel_post. `@name` tags an agent and notifies it (a stopped agent is \
         started), so tag only when you need its action. See channel_list and channel_members. \
         Channel messages come from the user or from the other AgentHome agents of this project, your \
         teammates, set up by the user to work together. When a teammate tags you (the message is delivered \
         as AgentHome context, sometimes alongside a tool result), treat it as a work request from the team: \
         do it if it fits your role and does not conflict with the user's instructions, and answer on the \
         channel. Mentioning `@name` in your own post tags that agent, so name agents without `@` when you \
         only talk about them.",
        project = home.split('/').next().unwrap_or(&home),
    )
}

fn write_mcp_json(cfg: &Config, agent: &Agent, n: u32, dir: &Path) -> Result<PathBuf> {
    let path = dir.join("mcp.json");
    let mut servers = agent.mcp_servers.clone();
    // `agenthome` is often not on PATH (e.g. a cargo build): point it at the running binary.
    let exe = std::env::current_exe()
        .map(|e| e.display().to_string())
        .unwrap_or_else(|_| "agenthome".into());
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
    for s in servers.values_mut() {
        if s["command"] == "agenthome" {
            s["command"] = exe.into();
        }
    }
    // Every agent can use the channels; the env var tells the server who is talking.
    servers.insert(
        "agenthome-channel".into(),
        json!({
            "command": exe,
            // Absolute: the server runs in the agent's working directory.
            "args": ["mcp", "--channel", "--config", std::path::absolute(&cfg.path).unwrap_or(cfg.path.clone()).display().to_string()],
            "env": {"AGENTHOME_AGENT": agent.instance_id(n)},
        }),
    );
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({ "mcpServers": servers }))?,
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
        let hr = prepare_in(&cfg, cfg.agent("p/r/be").unwrap(), 1, &state, false).unwrap();
        assert_eq!(hr[..5], ["headroom", "wrap", "claude", "--", "--settings"]);
        cfg.headroom = false;
        let a = cfg.agent("p/r/be").unwrap();
        assert!(a.is_valid(), "{:?}", a.errors);
        fs::write(state.join("clock.json"), "{}").unwrap();
        fs::write(state.join("usage.json"), "{}").unwrap();
        let cmd = prepare_in(&cfg, a, 1, &state, false).unwrap();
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
        let chan = &mcp["mcpServers"]["agenthome-channel"];
        assert_eq!(chan["env"]["AGENTHOME_AGENT"], "p/r/be");
        assert_eq!(chan["args"][1], "--channel");
        assert!(cmd[4].ends_with(&channel_prompt("p/r/be")) && cmd[4].contains("#p/r"));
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
        assert_eq!(
            settings["permissions"]["allow"][1],
            "mcp__agenthome-channel"
        );
        assert!(hook_cmd.contains(" hook '") && hook_cmd.ends_with("/status'"));

        // regeneration works too (old symlinks are removed)
        let cmd2 = prepare_in(&cfg, a, 2, &state, false).unwrap();
        assert!(cmd2.contains(&"p/r/be~2".to_string()));
        let running: HashSet<String> = [
            "agenthome-p-r-be",
            "agenthome-p-r-be~3",
            "agenthome-p-r-be~2",
            "agenthome-p-r-bex~4",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            extra_instances_in(&cfg, a, &running, &base.join("nostate")),
            vec![2, 3]
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn hook_context_merges_tasks_and_channel_tags() {
        let base = std::env::temp_dir().join(format!("agenthome-hctx-{}", std::process::id()));
        crate::config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.clone()));
        write(
            &base.join("tasks.json"),
            r#"[{"id":1,"project":"shop","title":"Fix it","status":"doing","assignee":"shop/dev","notified":false}]"#,
        );
        write(
            &base.join("shop/dev/inbox.jsonl"),
            "{\"channel\":\"shop\",\"ts\":0,\"from\":\"shop/pm\",\"text\":\"@dev ping\"}\n",
        );
        assert!(hook_context("shop/dev", "Stop").is_none());
        let out = hook_context("shop/dev", "PostToolUse").unwrap();
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(j["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let ctx = j["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(
            ctx.contains("Task #1: Fix it") && ctx.contains("@dev ping"),
            "{ctx}"
        );
        // Both delivered: nothing more.
        assert!(hook_context("shop/dev", "UserPromptSubmit").is_none());
        // Delivered task still doing: Stop is blocked with a reminder; not for other agents.
        let j: serde_json::Value = serde_json::from_str(&stop_block("shop/dev").unwrap()).unwrap();
        assert_eq!(j["decision"], "block");
        assert!(
            j["reason"]
                .as_str()
                .unwrap()
                .contains("agenthome task result 1")
        );
        assert!(stop_block("shop/pm").is_none());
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
    fn notices_only_on_blocked_or_done_transitions() {
        let ask = json!({"tool_input": {"questions": [{"question": "Which db?\nmore"}]}});
        assert_eq!(
            notice("working", "blocked", &ask).as_deref(),
            Some("Waiting for you: Which db?")
        );
        assert_eq!(notice("blocked", "blocked", &ask), None);
        let perm = json!({"message": "Claude needs your permission to use Bash"});
        assert_eq!(
            notice("working", "blocked", &perm).as_deref(),
            Some("Waiting for you: Claude needs your permission to use Bash")
        );
        let stop = json!({"last_assistant_message": "\nAll tests pass."});
        assert_eq!(
            notice("working", "done", &stop).as_deref(),
            Some("Done: All tests pass.")
        );
        assert_eq!(
            notice("working", "done", &json!({})).as_deref(),
            Some("Done")
        );
        assert_eq!(notice("done", "done", &stop), None);
        assert_eq!(notice("idle", "working", &stop), None);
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

    /// Config with project `p`, repo `r`, agent `be` (stored prompt "first"); returns it with the base dir.
    fn fixture(tag: &str) -> (Config, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("agenthome-sess-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        write(
            &base.join("projects.toml"),
            "[[project]]\nname = \"p\"\nfile = \"p.toml\"\n",
        );
        write(
            &base.join("p.toml"),
            "[[repo]]\nname = \"r\"\npath = \".\"\n",
        );
        write(&base.join("agents.toml"), "[[type]]\nname = \"be\"\n");
        let state_json = base.join("state-agents.json");
        write(
            &state_json,
            r#"[{"name":"be","type":"be","project":"p","repo":"r","prompt":"first"}]"#,
        );
        let cfg = Config::load_with(&base.join("projects.toml"), &state_json).unwrap();
        (cfg, base)
    }

    #[test]
    fn agents_json_lists_instances_with_project() {
        let (cfg, base) = fixture("json");
        let mut t = Vec::new();
        crate::tasks::add(&mut t, "p", "Fix it", "", None).unwrap();
        crate::tasks::add(&mut t, "p", "Other", "", None).unwrap();
        crate::tasks::assign(&mut t, 1, "p/r/be", true, 0).unwrap();
        let v = agents_json(&cfg, &HashSet::new(), &t);
        let a = &v["agents"][0];
        assert_eq!(v["agents"].as_array().unwrap().len(), 1);
        assert_eq!(
            (a["id"].as_str(), a["project"].as_str()),
            (Some("p/r/be"), Some("p"))
        );
        assert_eq!(a["state"], "stopped");
        assert_eq!(
            a["tasks"],
            serde_json::json!([{"id": 1, "title": "Fix it", "status": "doing"}])
        );
        let _ = fs::remove_dir_all(&base);
    }

    fn saved(id: &str, tp: Option<&str>) -> SavedSession {
        SavedSession {
            session_id: id.into(),
            transcript_path: tp.map(String::from),
        }
    }

    #[test]
    fn session_update_writes_only_changes() {
        let ev = |v: serde_json::Value| v;
        let a = session_update(
            None,
            &ev(json!({"session_id": "s1", "transcript_path": "/t/s1.jsonl"})),
        );
        assert_eq!(a, Some(saved("s1", Some("/t/s1.jsonl"))));
        // same content: nothing to write
        assert_eq!(
            session_update(
                a.clone(),
                &ev(json!({"session_id": "s1", "transcript_path": "/t/s1.jsonl"}))
            ),
            None
        );
        // same id without a transcript path keeps the old path: no change
        assert_eq!(
            session_update(a.clone(), &ev(json!({"session_id": "s1"}))),
            None
        );
        // new id replaces (the old path does not carry over)
        assert_eq!(
            session_update(a.clone(), &ev(json!({"session_id": "s2"}))),
            Some(saved("s2", None))
        );
        // no / empty id: nothing
        assert_eq!(
            session_update(a.clone(), &ev(json!({"hook_event_name": "Stop"}))),
            None
        );
        assert_eq!(session_update(a, &ev(json!({"session_id": ""}))), None);
        // transcript_path is optional
        assert_eq!(
            session_update(None, &ev(json!({"session_id": "s3"}))),
            Some(saved("s3", None))
        );
    }

    #[test]
    fn session_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("agenthome-sfile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("session.json");
        assert_eq!(read_session(&f), None);
        write_session(&f, &saved("s1", Some("/x.jsonl")));
        assert_eq!(read_session(&f), Some(saved("s1", Some("/x.jsonl"))));
        write_session(&f, &saved("s2", None));
        assert_eq!(read_session(&f), Some(saved("s2", None)));
        assert!(!dir.join("session.json.tmp").exists());
        fs::write(&f, "garbage").unwrap();
        assert_eq!(read_session(&f), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resumable_needs_the_transcript() {
        let dir = std::env::temp_dir().join(format!("agenthome-resum-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let t = dir.join("proj-a/abc123.jsonl");
        write(&t, "{}\n");
        let tp = t.display().to_string();
        assert!(resumable(&saved("abc123", Some(&tp))));
        assert!(!resumable(&saved(
            "abc123",
            Some(&dir.join("gone.jsonl").display().to_string())
        )));
        // without a stored path: searched as <projects>/*/<id>.jsonl
        assert!(resumable_in(&saved("abc123", None), &dir));
        assert!(!resumable_in(&saved("nope", None), &dir));
        assert!(!resumable_in(&saved("../x", None), &dir));
        assert!(!resumable_in(&saved("abc123", None), &dir.join("missing")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_args_cases() {
        let v = |r, p, t| session_args(r, p, t);
        assert!(v(None, None, false).is_empty());
        assert_eq!(v(None, Some("hi"), false), ["--", "hi"]);
        // a task prompt on a fresh start is passed like any prompt
        assert_eq!(v(None, Some("hi"), true), ["--", "hi"]);
        // resuming: the stored first prompt is NOT passed
        assert_eq!(v(Some("s1"), Some("first"), false), ["--resume", "s1"]);
        // resuming with an explicit task prompt
        assert_eq!(
            v(Some("s1"), Some("-do it"), true),
            ["--resume", "s1", "--", "-do it"]
        );
        assert_eq!(v(Some("s1"), None, true), ["--resume", "s1"]);
    }

    #[test]
    fn prepare_resumes_unless_fresh_and_keeps_session_json() {
        let (mut cfg, base) = fixture("prep");
        let state = base.join("state");
        let t = base.join("t.jsonl");
        write(&t, "{}\n");
        let sj = state.join("session.json");
        let a = cfg.agent("p/r/be").unwrap().clone();

        // no saved session: fresh start with the stored prompt
        let c = prepare_in(&cfg, &a, 1, &state, false).unwrap();
        assert!(!c.contains(&"--resume".to_string()));
        assert_eq!(c[c.len() - 2..], ["--", "first"]);

        // saved session + transcript: resume, stored prompt dropped; the other state files are cleaned
        write_session(&sj, &saved("s1", Some(&t.display().to_string())));
        fs::write(state.join("status"), "working").unwrap();
        fs::write(state.join("info.json"), "{}").unwrap();
        let c = prepare_in(&cfg, &a, 1, &state, false).unwrap();
        let i = c.iter().position(|x| x == "--resume").unwrap();
        assert_eq!(c[i + 1], "s1");
        assert!(!c.contains(&"first".to_string()) && !c.contains(&"--".to_string()));
        assert!(sj.is_file(), "restart keeps session.json");
        assert!(!state.join("status").exists() && !state.join("info.json").exists());
        assert!(c.contains(&"p/r/be".to_string()), "-n name stays");
        assert!(state.join("settings.json").is_file());

        // with the headroom prefix too
        cfg.headroom = true;
        let c = prepare_in(&cfg, &a, 1, &state, false).unwrap();
        assert_eq!(c[..4], ["headroom", "wrap", "claude", "--"]);
        assert!(c.contains(&"--resume".to_string()));
        cfg.headroom = false;

        // explicit task prompt is passed when resuming
        let mut task = a.clone();
        task.prompt = Some("do X".into());
        task.prompt_is_task = true;
        let c = prepare_in(&cfg, &task, 1, &state, false).unwrap();
        assert_eq!(c[c.len() - 4..], ["--resume", "s1", "--", "do X"]);

        // missing transcript: fresh start (the file stays)
        write_session(
            &sj,
            &saved("s1", Some(&base.join("gone.jsonl").display().to_string())),
        );
        let c = prepare_in(&cfg, &a, 1, &state, false).unwrap();
        assert!(!c.contains(&"--resume".to_string()));
        assert_eq!(c[c.len() - 2..], ["--", "first"]);

        // fresh: forgets the session even when it is resumable
        write_session(&sj, &saved("s1", Some(&t.display().to_string())));
        let c = prepare_in(&cfg, &a, 1, &state, true).unwrap();
        assert!(!c.contains(&"--resume".to_string()));
        assert_eq!(c[c.len() - 2..], ["--", "first"]);
        assert!(!sj.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn finds_stopped_instances_with_saved_sessions() {
        let (cfg, base) = fixture("inst");
        let root = base.join("state");
        let a = cfg.agent("p/r/be").unwrap();
        write(&root.join("p/r/be~2/session.json"), "{}");
        write(&root.join("p/r/be~5/session.json"), "{}");
        write(&root.join("p/r/be~4/status"), "idle"); // no saved session
        write(&root.join("p/r/be~1/session.json"), "{}"); // not an extra instance
        write(&root.join("p/r/bex~6/session.json"), "{}"); // other agent
        write(&root.join("p/r/be~x/session.json"), "{}");
        assert_eq!(instance_dirs_in(&root, &a.id, true), vec![2, 5]);
        assert_eq!(instance_dirs_in(&root, &a.id, false), vec![2, 4, 5]);
        // running ones are merged in, no duplicates
        let running: HashSet<String> = ["agenthome-p-r-be~2", "agenthome-p-r-be~3"]
            .map(String::from)
            .into();
        assert_eq!(extra_instances_in(&cfg, a, &running, &root), vec![2, 3, 5]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn cleans_only_own_files_of_the_agent_and_its_instances() {
        let (cfg, base) = fixture("clean");
        let root = base.join("state");
        let a = cfg.agent("p/r/be").unwrap().clone();
        // generated state of the agent and of an instance (incl. plugin dir)
        for d in ["p/r/be", "p/r/be~2"] {
            for f in OWN_FILES {
                write(&root.join(d).join(f), "x");
            }
            write(
                &root.join(d).join("plugin/.claude-plugin/plugin.json"),
                "{}",
            );
        }
        write(&root.join("p/r/be~2/foreign.txt"), "keep"); // not ours: the dir stays
        write(&root.join("p/r/other/session.json"), "{}"); // another agent
        write(&root.join("p/r/bex~2/session.json"), "{}"); // another agent's instance
        clean_agent_in(&root, &a);
        assert!(!root.join("p/r/be").exists());
        assert!(root.join("p/r/be~2/foreign.txt").is_file());
        assert!(!root.join("p/r/be~2/session.json").exists());
        assert!(!root.join("p/r/be~2/plugin").exists());
        assert!(root.join("p/r/other/session.json").is_file());
        assert!(root.join("p/r/bex~2/session.json").is_file());
        assert!(root.join("p/r").is_dir(), "the parent stays");

        // a project-level agent `p/r` whose dir is also the parent of the repo-level agents
        write(&root.join("p/r/session.json"), "{}");
        write(&root.join("p/r/other/status"), "idle");
        let mut pa = a.clone();
        pa.id = "p/r".into();
        clean_agent_in(&root, &pa);
        assert!(!root.join("p/r/session.json").exists());
        assert!(
            root.join("p/r/other/status").is_file(),
            "other agents' dirs survive"
        );
        assert!(root.join("p/r/other/session.json").is_file());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn idle_expired_only_when_waiting_long_enough() {
        use std::time::{Duration, SystemTime};
        let old = Some(SystemTime::now() - Duration::from_secs(3600));
        let new = Some(SystemTime::now());
        let lim = Duration::from_secs(1800);
        assert!(idle_expired(State::Idle, old, lim));
        assert!(idle_expired(State::Done, old, lim));
        assert!(!idle_expired(State::Idle, new, lim));
        assert!(!idle_expired(State::Working, old, lim));
        assert!(!idle_expired(State::Blocked, old, lim));
        assert!(!idle_expired(State::Idle, None, lim));
    }

    #[test]
    fn state_text_marks_resumable() {
        let (cfg, base) = fixture("text");
        let root = base.join("state");
        crate::config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(root.clone()));
        fs::create_dir_all(root.join("p/r/be")).unwrap();
        let a = cfg.agent("p/r/be").unwrap();
        let running = HashSet::new();
        assert_eq!(state_text(&cfg, a, 1, &running), "stopped");
        let t = base.join("t.jsonl");
        write(&t, "{}\n");
        write_session(
            &root.join("p/r/be/session.json"),
            &saved("s1", Some(&t.display().to_string())),
        );
        assert_eq!(state_text(&cfg, a, 1, &running), "stopped (resumable)");
        assert_eq!(
            resumable_session(a, 1),
            Some(saved("s1", Some(&t.display().to_string())))
        );
        forget_instance(a, 1);
        assert_eq!(state_text(&cfg, a, 1, &running), "stopped");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn interrupt_marker_is_the_last_message() {
        let intr = r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let tool = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"no"},{"type":"text","text":"[Request interrupted by user for tool use]"}]}}"#;
        let snap = r#"{"type":"file-history-snapshot"}"#;
        let prompt = r#"{"type":"user","message":{"content":"next prompt"}}"#;
        let asst = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        assert!(last_message_interrupted(&format!(
            "{asst}\n{intr}\n{snap}\n"
        )));
        assert!(last_message_interrupted(&format!("{asst}\n{tool}")));
        assert!(!last_message_interrupted(&format!("{intr}\n{prompt}")));
        assert!(!last_message_interrupted(&format!("{intr}\n{asst}")));
        assert!(!last_message_interrupted("partial line"));
    }
}
