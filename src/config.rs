//! Konfig beolvasása és ellenőrzése (`agents.toml`).

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum EditorMode {
    #[default]
    Window,
    Split,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_editor")]
    pub editor: String,
    #[serde(default)]
    pub editor_mode: EditorMode,
    /// Grafikus editor (pl. `code`): nem tmuxban indul. Ha nincs megadva, a név alapján tippel.
    pub editor_gui: Option<bool>,
    #[serde(default = "default_prefix")]
    pub tmux_prefix: String,
    #[serde(default = "default_claude")]
    pub claude_bin: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            editor: default_editor(),
            editor_mode: EditorMode::default(),
            editor_gui: None,
            tmux_prefix: default_prefix(),
            claude_bin: default_claude(),
        }
    }
}

fn default_editor() -> String {
    "nvim".into()
}
fn default_prefix() -> String {
    "agenthome".into()
}
fn default_claude() -> String {
    "claude".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub name: String,
    pub workdir: String,
    pub role: Option<String>,
    pub role_file: Option<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    pub editor: Option<String>,
    pub editor_gui: Option<bool>,
    /// true: csak az itt megadott MCP-k töltődnek be (`--strict-mcp-config`).
    #[serde(default = "default_true")]
    pub strict_mcp: bool,

    /// Ellenőrzéskor talált hibák; hibás agent nem indítható.
    #[serde(skip)]
    pub errors: Vec<String>,
}

impl Agent {
    pub fn workdir_path(&self) -> PathBuf {
        expand(&self.workdir)
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// A role szövege (inline vagy fájlból).
    pub fn role_text(&self) -> Result<Option<String>> {
        if let Some(r) = &self.role {
            return Ok(Some(r.trim().to_string()));
        }
        if let Some(f) = &self.role_file {
            let p = expand(f);
            let s = std::fs::read_to_string(&p)
                .with_context(|| format!("role_file nem olvasható: {}", p.display()))?;
            return Ok(Some(s.trim().to_string()));
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default, rename = "agent")]
    pub agents: Vec<Agent>,
    /// MCP szerverek: név -> a Claude Code `mcpServers` bejegyzése, változatlanul továbbadva.
    #[serde(default)]
    pub mcp: BTreeMap<String, serde_json::Value>,
    /// Skillek: név -> mappa, amiben SKILL.md van.
    #[serde(default)]
    pub skills: BTreeMap<String, String>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("nem olvasható a konfig: {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("hibás konfig: {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config> {
        let mut cfg: Config = toml::from_str(text)?;
        if cfg.settings.tmux_prefix.trim().is_empty() {
            bail!("settings.tmux_prefix nem lehet üres");
        }
        cfg.validate();
        Ok(cfg)
    }

    fn validate(&mut self) {
        let mut seen = HashSet::new();
        let mcp = &self.mcp;
        let skills = &self.skills;
        for a in &mut self.agents {
            let mut errs = Vec::new();
            if a.name.is_empty()
                || !a
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                errs.push(format!(
                    "érvénytelen név '{}' (csak betű, szám, '-' és '_' lehet)",
                    a.name
                ));
            }
            if !seen.insert(a.name.clone()) {
                errs.push(format!("az '{}' név többször szerepel", a.name));
            }
            if !a.workdir_path().is_dir() {
                errs.push(format!("a munkamappa nem létezik: {}", a.workdir));
            }
            if a.role.is_some() && a.role_file.is_some() {
                errs.push("a 'role' és 'role_file' közül csak egy adható meg".into());
            }
            if let Some(f) = &a.role_file
                && !expand(f).is_file()
            {
                errs.push(format!("a role_file nem létezik: {f}"));
            }
            for m in &a.mcp {
                if !mcp.contains_key(m) {
                    errs.push(format!("ismeretlen MCP: '{m}' (nincs [mcp.{m}] szekció)"));
                }
            }
            for s in &a.skills {
                match skills.get(s) {
                    None => errs.push(format!("ismeretlen skill: '{s}' (nincs a [skills] alatt)")),
                    Some(dir) if !expand(dir).join("SKILL.md").is_file() => {
                        errs.push(format!("a '{s}' skill mappájában nincs SKILL.md: {dir}"))
                    }
                    _ => {}
                }
            }
            a.errors = errs;
        }
    }

    pub fn agent(&self, name: &str) -> Result<&Agent> {
        match self.agents.iter().find(|a| a.name == name) {
            Some(a) => Ok(a),
            None => bail!("nincs ilyen agent: {name}"),
        }
    }

    pub fn session_name(&self, agent: &Agent) -> String {
        format!("{}-{}", self.settings.tmux_prefix, agent.name)
    }
}

/// `~` és környezeti változók kibontása.
pub fn expand(p: &str) -> PathBuf {
    PathBuf::from(
        shellexpand::full(p)
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| shellexpand::tilde(p).into_owned()),
    )
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// `$XDG_CONFIG_HOME/agenthome/agents.toml`, alapból `~/.config/agenthome/agents.toml` (macOS-en is).
pub fn default_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("agenthome/agents.toml")
}

/// `$XDG_STATE_HOME/agenthome`, alapból `~/.local/state/agenthome`.
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join("agenthome")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_validates() {
        let tmp = std::env::temp_dir();
        let text = format!(
            r#"
[settings]
editor = "hx"

[[agent]]
name = "ok"
workdir = "{tmp}"
role = "hello"
mcp = ["pg"]

[[agent]]
name = "bad"
workdir = "/nincs/ilyen/mappa"
role = "a"
role_file = "/b"
mcp = ["nope"]
skills = ["nincs"]

[[agent]]
name = "ok"
workdir = "{tmp}"

[mcp.pg]
command = "npx"
args = ["x"]
"#,
            tmp = tmp.display()
        );
        let cfg = Config::parse(&text).unwrap();
        assert_eq!(cfg.settings.editor, "hx");
        assert_eq!(cfg.settings.tmux_prefix, "agenthome");
        assert!(cfg.agents[0].is_valid(), "{:?}", cfg.agents[0].errors);
        assert!(cfg.agents[0].strict_mcp);
        assert_eq!(cfg.agents[1].errors.len(), 5, "{:?}", cfg.agents[1].errors);
        assert!(!cfg.agents[2].is_valid());
        assert_eq!(cfg.mcp["pg"]["command"], "npx");
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(Config::parse("[[agent]]\nname='a'\nworkdir='/'\nrol='typo'\n").is_err());
    }
}
