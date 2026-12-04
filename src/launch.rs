//! Az indításhoz szükséges fájlok (mcp.json, plugin mappa) és a `claude` parancs összeállítása.

use crate::config::{Agent, Config, expand, state_dir};
use crate::tmux;
use anyhow::{Context, Result, bail};
use serde_json::{Map, json};
use std::fs;
use std::path::{Path, PathBuf};

/// Elindítja az agentet a saját tmux sessionjében. Visszaadja a session nevét.
pub fn start(cfg: &Config, agent: &Agent) -> Result<String> {
    let session = cfg.session_name(agent);
    if tmux::has_session(&session) {
        bail!("a(z) '{}' agent már fut ({session})", agent.name);
    }
    let cmd = prepare(cfg, agent)?;
    tmux::new_session(&session, &agent.workdir_path(), &cmd)?;
    Ok(session)
}

/// Leállítja az agent tmux sessionjét (és az esetleges külön editor sessiont nem bántja).
pub fn stop(cfg: &Config, agent: &Agent) -> Result<()> {
    let session = cfg.session_name(agent);
    if !tmux::has_session(&session) {
        bail!("a(z) '{}' agent nem fut", agent.name);
    }
    tmux::kill_session(&session)
}

/// Legenerálja az agent fájljait a state mappába, és visszaadja a teljes parancsot (program + argumentumok).
pub fn prepare(cfg: &Config, agent: &Agent) -> Result<Vec<String>> {
    prepare_in(cfg, agent, &state_dir().join(&agent.name))
}

pub fn prepare_in(cfg: &Config, agent: &Agent, dir: &Path) -> Result<Vec<String>> {
    if !agent.is_valid() {
        bail!(
            "a(z) '{}' agent hibás: {}",
            agent.name,
            agent.errors.join("; ")
        );
    }
    fs::create_dir_all(dir).with_context(|| format!("nem hozható létre: {}", dir.display()))?;

    let mut cmd = vec![cfg.settings.claude_bin.clone()];

    if let Some(role) = agent.role_text()?
        && !role.is_empty()
    {
        cmd.push("--append-system-prompt".into());
        cmd.push(role);
    }

    // MCP: mindig generálunk mcp.json-t, így strict módban üres lista = nincs MCP.
    let mcp_path = write_mcp_json(cfg, agent, dir)?;
    if !agent.mcp.is_empty() || agent.strict_mcp {
        // `=` alak, mert a --mcp-config több értéket is elnyelne.
        cmd.push(format!("--mcp-config={}", mcp_path.display()));
    }
    if agent.strict_mcp {
        cmd.push("--strict-mcp-config".into());
    }

    if let Some(plugin) = write_plugin_dir(cfg, agent, dir)? {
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
    cmd.push(agent.name.clone());
    cmd.extend(agent.extra_args.iter().cloned());
    Ok(cmd)
}

fn write_mcp_json(cfg: &Config, agent: &Agent, dir: &Path) -> Result<PathBuf> {
    let mut servers = Map::new();
    for name in &agent.mcp {
        servers.insert(name.clone(), cfg.mcp[name].clone());
    }
    let path = dir.join("mcp.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({ "mcpServers": servers }))?,
    )
    .with_context(|| format!("nem írható: {}", path.display()))?;
    Ok(path)
}

/// Ideiglenes plugin mappa, a kiválasztott skillek symlinkjeivel. Skillek nélkül törli és `None`.
fn write_plugin_dir(cfg: &Config, agent: &Agent, dir: &Path) -> Result<Option<PathBuf>> {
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
    for s in &agent.skills {
        let target = expand(&cfg.skills[s]);
        let target = target.canonicalize().unwrap_or(target);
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

    #[test]
    fn builds_command_and_files() {
        let base = std::env::temp_dir().join(format!("agenthome-test-{}", std::process::id()));
        let skill = base.join("skills/rev");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: rev\n---\n").unwrap();
        let text = format!(
            r#"
[[agent]]
name = "be"
workdir = "{base}"
role = "Te egy \"idézett\"\nfejlesztő vagy."
mcp = ["pg"]
skills = ["rev"]
model = "opus"
extra_args = ["--verbose"]

[mcp.pg]
type = "http"
url = "https://example.com/mcp"

[skills]
rev = "{skill}"
"#,
            base = base.display(),
            skill = skill.display()
        );
        let cfg = Config::parse(&text).unwrap();
        let a = &cfg.agents[0];
        assert!(a.is_valid(), "{:?}", a.errors);
        let state = base.join("state");
        let cmd = prepare_in(&cfg, a, &state).unwrap();
        assert_eq!(cmd[0], "claude");
        assert_eq!(cmd[1], "--append-system-prompt");
        assert!(cmd[2].contains("\"idézett\""));
        assert!(cmd.contains(&"--strict-mcp-config".to_string()));
        assert!(cmd.contains(&"--plugin-dir".to_string()));
        assert_eq!(cmd.last().unwrap(), "--verbose");

        let mcp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(state.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["pg"]["url"], "https://example.com/mcp");
        assert!(state.join("plugin/skills/rev/SKILL.md").is_file());
        assert!(state.join("plugin/.claude-plugin/plugin.json").is_file());

        // újragenerálás is működik (a régi symlinkek törlődnek)
        prepare_in(&cfg, a, &state).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }
}
