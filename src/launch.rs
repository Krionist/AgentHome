//! Az indításhoz szükséges fájlok (mcp.json, plugin mappa) és a `claude` parancs összeállítása.

use crate::config::{Agent, Config, state_dir};
use crate::tmux;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Az agent állapota; a sorrend a fontosság (a csoportsor a legfontosabbat mutatja).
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
    /// Az agent `n`. példányának állapota. `running`: a futó tmux sessionök neve.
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

    pub fn label(self) -> &'static str {
        match self {
            State::Invalid => "hibás",
            State::Stopped => "áll",
            State::Idle => "tétlen",
            State::Done => "kész",
            State::Working => "dolgozik",
            State::Blocked => "vár rád",
        }
    }
}

fn agent_dir(agent: &Agent, n: u32) -> PathBuf {
    state_dir().join(agent.instance_id(n))
}

/// Ide írják a hookok a példány állapotát (`working`, `blocked`, `done`, `idle`).
pub fn status_file(agent: &Agent, n: u32) -> PathBuf {
    agent_dir(agent, n).join("status")
}

/// A futó további példányok (2, 3, …) sorszáma, növekvő sorrendben. Az 1. példányt nem tartalmazza.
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

/// Elindítja az agent `n`. példányát a saját tmux sessionjében. Visszaadja a session nevét.
pub fn start(cfg: &Config, agent: &Agent, n: u32) -> Result<String> {
    let session = cfg.instance_session(agent, n);
    if tmux::has_session(&session) {
        bail!("a(z) '{}' már fut ({session})", agent.instance_id(n));
    }
    let cmd = prepare(cfg, agent, n)?;
    tmux::new_session(&session, &agent.dir, &cmd)?;
    Ok(session)
}

/// Új példány a legkisebb szabad sorszámmal (2-től). Visszaadja a sorszámot és a sessiont.
pub fn spawn(cfg: &Config, agent: &Agent) -> Result<(u32, String)> {
    let n = (2..)
        .find(|&n| !tmux::has_session(&cfg.instance_session(agent, n)))
        .expect("van szabad sorszám");
    Ok((n, start(cfg, agent, n)?))
}

/// Leállítja a példány tmux sessionjét (és az esetleges külön editor sessiont nem bántja).
pub fn stop(cfg: &Config, agent: &Agent, n: u32) -> Result<()> {
    let session = cfg.instance_session(agent, n);
    if !tmux::has_session(&session) {
        bail!("a(z) '{}' nem fut", agent.instance_id(n));
    }
    tmux::kill_session(&session)
}

/// Leállítja az agent összes futó példányát (az 1. és a ~N-eket); ha nem fut egy sem, nem hiba.
pub fn stop_all(cfg: &Config, agent: &Agent) -> Result<()> {
    let extra = extra_instances(cfg, agent, &tmux::sessions());
    for n in std::iter::once(1).chain(extra) {
        if tmux::has_session(&cfg.instance_session(agent, n)) {
            stop(cfg, agent, n)?;
        }
    }
    Ok(())
}

/// Legenerálja a példány fájljait a state mappába, és visszaadja a teljes parancsot (program + argumentumok).
pub fn prepare(cfg: &Config, agent: &Agent, n: u32) -> Result<Vec<String>> {
    prepare_in(cfg, agent, n, &agent_dir(agent, n))
}

pub fn prepare_in(cfg: &Config, agent: &Agent, n: u32, dir: &Path) -> Result<Vec<String>> {
    if !agent.is_valid() {
        bail!(
            "a(z) '{}' agent hibás: {}",
            agent.name,
            agent.errors.join("; ")
        );
    }
    fs::create_dir_all(dir).with_context(|| format!("nem hozható létre: {}", dir.display()))?;

    let mut cmd = vec![cfg.settings.claude_bin.clone()];

    let _ = fs::remove_file(dir.join("status")); // régi állapot ne látszódjon
    cmd.push("--settings".into());
    cmd.push(write_settings(dir)?.display().to_string());

    if let Some(role) = agent.role_text()?
        && !role.is_empty()
    {
        cmd.push("--append-system-prompt".into());
        cmd.push(role);
    }

    // MCP: mindig generálunk mcp.json-t, így strict módban üres lista = nincs MCP.
    let mcp_path = write_mcp_json(agent, dir)?;
    if !agent.mcp.is_empty() || agent.strict_mcp {
        // `=` alak, mert a --mcp-config több értéket is elnyelne.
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
    cmd.push("-n".into());
    cmd.push(agent.instance_id(n));
    cmd.extend(agent.extra_args.iter().cloned());
    if let Some(p) = &agent.prompt {
        // `--`: a `-`-lel kezdődő prompt se értelmeződjön kapcsolóként.
        cmd.push("--".into());
        cmd.push(p.clone());
    }
    Ok(cmd)
}

/// Claude Code beállítás az állapotjelző hookokkal (a felhasználó saját hookjai mellé töltődik).
fn write_settings(dir: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("az agenthome útvonala nem állapítható meg")?;
    let command = format!(
        "{} hook {}",
        sh_quote(&exe.display().to_string()),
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
    ];
    let hooks: serde_json::Map<_, _> = events
        .iter()
        .map(|e| (e.to_string(), hook.clone()))
        .collect();
    let path = dir.join("settings.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({ "hooks": hooks }))?,
    )
    .with_context(|| format!("nem írható: {}", path.display()))?;
    Ok(path)
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A hook esemény (stdin JSON) alapján az új állapot; `None`: marad a régi.
// ponytail: Esc-es megszakításkor nincs Stop esemény, ilyenkor "dolgozik" marad a következő promptig.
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

/// `agenthome hook <fájl>`: a Claude Code hook belépési pontja. Soha nem hibázik, hogy ne zavarja az agentet.
pub fn hook(file: &Path) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    if let Some(state) = serde_json::from_str(&input)
        .ok()
        .as_ref()
        .and_then(hook_state)
    {
        let _ = fs::write(file, state);
    }
}

fn write_mcp_json(agent: &Agent, dir: &Path) -> Result<PathBuf> {
    let path = dir.join("mcp.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({ "mcpServers": agent.mcp_servers }))?,
    )
    .with_context(|| format!("nem írható: {}", path.display()))?;
    Ok(path)
}

/// Ideiglenes plugin mappa, a kiválasztott skillek symlinkjeivel. Skillek nélkül törli és `None`.
fn write_plugin_dir(agent: &Agent, dir: &Path) -> Result<Option<PathBuf>> {
    let plugin = dir.join("plugin");
    if plugin.exists() {
        fs::remove_dir_all(&plugin)
            .with_context(|| format!("nem törölhető: {}", plugin.display()))?;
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
            .with_context(|| format!("symlink hiba: {}", target.display()))?;
    }
    Ok(Some(plugin))
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("csak Linux / macOS támogatott"))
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
role = "Te egy \"idézett\"\nfejlesztő vagy."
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
        let cfg = Config::load_with(&base.join("projects.toml"), &state_json).unwrap();
        let a = cfg.agent("p/r/be").unwrap();
        assert!(a.is_valid(), "{:?}", a.errors);
        let state = base.join("state");
        let cmd = prepare_in(&cfg, a, 1, &state).unwrap();
        assert_eq!(cmd[0], "claude");
        assert_eq!(cmd[1], "--settings");
        assert_eq!(cmd[3], "--append-system-prompt");
        assert!(cmd[4].contains("\"idézett\""));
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
        assert!(hook_cmd.contains(" hook '") && hook_cmd.ends_with("/status'"));

        // újragenerálás is működik (a régi symlinkek törlődnek)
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
}
