//! Config: `projects.toml` → project files; `agents.toml` (types) + `agents.json` (created agents).

use crate::store::{self, Entry};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// MCP servers: name -> Claude Code `mcpServers` entry, passed through unchanged.
pub type McpMap = BTreeMap<String, serde_json::Value>;
/// Skills: name -> directory containing SKILL.md.
pub type SkillMap = BTreeMap<String, PathBuf>;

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
    /// GUI editor (e.g. `code`): not started in tmux. If unset, guessed from the name.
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
/// Clone of the `Agent` type (`[[type]]` deserializes into it) + name + repo.
pub struct Agent {
    pub name: String,
    pub role: Option<String>,
    /// Relative to the `agents.toml` directory.
    pub role_file: Option<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// The agent's first prompt (from `agents.json`).
    #[serde(skip)]
    pub prompt: Option<String>,
    pub editor: Option<String>,
    pub editor_gui: Option<bool>,
    /// true: only the MCPs listed here are loaded (`--strict-mcp-config`).
    #[serde(default = "default_true")]
    pub strict_mcp: bool,

    /// `project/repo/agent`
    #[serde(skip)]
    pub id: String,
    /// Feloldott munkamappa.
    #[serde(skip)]
    pub dir: PathBuf,
    #[serde(skip)]
    role_path: Option<PathBuf>,
    /// The agent's MCP servers (global + repo, repo wins).
    #[serde(skip)]
    pub mcp_servers: McpMap,
    /// The agent's skills (global + repo, repo wins).
    #[serde(skip)]
    pub skill_dirs: SkillMap,
    /// Errors found during validation; an invalid agent cannot be started.
    #[serde(skip)]
    pub errors: Vec<String>,
}

impl Agent {
    /// Instance id: the 1st is the agent itself (`p/r/dev`), the rest `p/r/dev~2`, `~3`, …
    pub fn instance_id(&self, n: u32) -> String {
        if n == 1 {
            self.id.clone()
        } else {
            format!("{}~{n}", self.id)
        }
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// The role text (inline or from a file).
    pub fn role_text(&self) -> Result<Option<String>> {
        if let Some(r) = &self.role {
            return Ok(Some(r.trim().to_string()));
        }
        if let Some(p) = &self.role_path {
            let s = std::fs::read_to_string(p)
                .with_context(|| format!("role_file unreadable: {}", p.display()))?;
            return Ok(Some(s.trim().to_string()));
        }
        Ok(None)
    }
}

pub struct Project {
    pub name: String,
    pub file: PathBuf,
    pub repos: Vec<Repo>,
    /// Set if the project file cannot be loaded (its repos are empty then).
    pub error: Option<String>,
}

pub struct Repo {
    pub name: String,
    /// `project/repo`
    pub id: String,
    pub path: PathBuf,
    pub agents: Vec<Agent>,
    /// Set if the repo or `agents.toml` cannot be loaded (its agents are empty then).
    pub error: Option<String>,
}

pub struct Config {
    pub settings: Settings,
    pub projects: Vec<Project>,
    /// The types of `agents.toml` (the `Agent` struct, without a repo yet).
    pub types: Vec<Agent>,
    /// Launch through `headroom wrap claude --` (set from the prefs, not from the TOML).
    pub headroom: bool,
    state_file: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectsFile {
    #[serde(default)]
    settings: Settings,
    #[serde(default, rename = "project")]
    projects: Vec<ProjectEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectEntry {
    name: String,
    file: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    #[serde(default, rename = "repo")]
    repos: Vec<RepoEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoEntry {
    name: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypesFile {
    #[serde(default, rename = "type")]
    types: Vec<Agent>,
    #[serde(default)]
    mcp: McpMap,
    #[serde(default)]
    skills: BTreeMap<String, String>,
}

/// Needed for loading, the same everywhere.
struct Ctx<'a> {
    types: &'a [Agent],
    entries: &'a [Entry],
    mcp: &'a McpMap,
    skills: &'a SkillMap,
}

fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("unreadable: {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("invalid: {}", path.display()))
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

fn name_error(kind: &str, name: &str, seen: &mut HashSet<String>) -> Option<String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Some(format!(
            "invalid {kind} name '{name}' (only letters, digits, '-' and '_' allowed)"
        ))
    } else if !seen.insert(name.to_string()) {
        Some(format!("{kind} name '{name}' appears more than once"))
    } else {
        None
    }
}

fn resolve_skills(base: &Path, skills: BTreeMap<String, String>) -> SkillMap {
    skills
        .into_iter()
        .map(|(k, v)| (k, resolve(base, &v)))
        .collect()
}

impl Config {
    /// Loads the whole tree. An error in `projects.toml`, `agents.toml` or `agents.json` is fatal;
    /// other errors are attached to their level of the tree.
    pub fn load(path: &Path) -> Result<Config> {
        Self::load_with(path, &state_dir().join("agents.json"))
    }

    pub(crate) fn load_with(path: &Path, state_file: &Path) -> Result<Config> {
        let raw: ProjectsFile = read_toml(path)?;
        if raw.settings.tmux_prefix.trim().is_empty() {
            bail!("settings.tmux_prefix must not be empty");
        }
        let base = parent(path);
        let types_file = types_path(path);
        let tf: TypesFile = read_toml(&types_file)?;
        let tdir = parent(&types_file);
        let skills = resolve_skills(tdir, tf.skills);
        let mut types = tf.types;
        let mut seen = HashSet::new();
        for t in &mut types {
            if let Some(e) = name_error("type", &t.name, &mut seen) {
                bail!("{}: {e}", types_file.display());
            }
            t.role_path = t.role_file.as_deref().map(|f| resolve(tdir, f));
        }
        let entries = store::load(state_file)?;
        let ctx = Ctx {
            types: &types,
            entries: &entries,
            mcp: &tf.mcp,
            skills: &skills,
        };
        let mut seen = HashSet::new();
        let projects = raw
            .projects
            .into_iter()
            .map(|e| {
                let mut p = Project {
                    file: resolve(base, &e.file),
                    name: e.name,
                    repos: Vec::new(),
                    error: None,
                };
                p.error = name_error("project", &p.name, &mut seen);
                if p.error.is_none() {
                    load_project(&mut p, &ctx);
                }
                p
            })
            .collect();
        Ok(Config {
            settings: raw.settings,
            projects,
            types,
            headroom: false,
            state_file: state_file.to_path_buf(),
        })
    }

    pub fn agents(&self) -> impl Iterator<Item = &Agent> {
        self.projects
            .iter()
            .flat_map(|p| &p.repos)
            .flat_map(|r| &r.agents)
    }

    pub fn agent(&self, id: &str) -> Result<&Agent> {
        match self.agents().find(|a| a.id == id) {
            Some(a) => Ok(a),
            None => bail!("no such agent: {id} (format: project/repo/agent)"),
        }
    }

    /// `project/repo/agent` or `project/repo/agent~N` → (agent, instance).
    pub fn instance(&self, id: &str) -> Result<(&Agent, u32)> {
        match id.split_once('~') {
            None => Ok((self.agent(id)?, 1)),
            Some((base, n)) => match n.parse() {
                Ok(n) if n >= 1 => Ok((self.agent(base)?, n)),
                _ => bail!("invalid instance number: {id}"),
            },
        }
    }

    /// New agent for a repo (`project/repo`), from the given type; the name defaults to the type name.
    /// Writes `agents.json`; `Config` is not updated (must be reloaded). Returns the id.
    pub fn add_agent(
        &self,
        repo_id: &str,
        kind: &str,
        name: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<String> {
        let Some((project, repo)) = repo_id.split_once('/') else {
            bail!("invalid repo: {repo_id} (format: project/repo)");
        };
        let repo_ok = self
            .projects
            .iter()
            .filter(|p| p.name == project)
            .flat_map(|p| &p.repos)
            .any(|r| r.name == repo && r.error.is_none());
        if !repo_ok {
            bail!("no such (valid) repo: {repo_id}");
        }
        if !self.types.iter().any(|t| t.name == kind) {
            bail!("no such type: {kind} (see agents.toml)");
        }
        let name = name.unwrap_or(kind);
        let mut entries = store::load(&self.state_file)?;
        let mut seen: HashSet<String> = entries
            .iter()
            .filter(|e| e.project == project && e.repo == repo)
            .map(|e| e.name.clone())
            .collect();
        if let Some(e) = name_error("agent", name, &mut seen) {
            bail!("{e}");
        }
        entries.push(Entry {
            name: name.into(),
            kind: kind.into(),
            project: project.into(),
            repo: repo.into(),
            prompt: prompt
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(String::from),
        });
        store::save(&self.state_file, &entries)?;
        Ok(format!("{repo_id}/{name}"))
    }

    /// Deletes the agent (`project/repo/agent`) from `agents.json`. Does not stop running instances.
    pub fn remove_agent(&self, id: &str) -> Result<()> {
        let Some((repo_id, name)) = id.rsplit_once('/') else {
            bail!("invalid agent: {id} (format: project/repo/agent)");
        };
        let mut entries = store::load(&self.state_file)?;
        let before = entries.len();
        entries.retain(|e| !(format!("{}/{}", e.project, e.repo) == repo_id && e.name == name));
        if entries.len() == before {
            bail!("no such agent: {id}");
        }
        store::save(&self.state_file, &entries)
    }

    /// Session of the agent's first instance.
    pub fn session_name(&self, agent: &Agent) -> String {
        self.instance_session(agent, 1)
    }

    // ponytail: "a-b/c" and "a/b-c" would yield the same session name; rare, a different separator would be needed.
    pub fn instance_session(&self, agent: &Agent, n: u32) -> String {
        format!(
            "{}-{}",
            self.settings.tmux_prefix,
            agent.instance_id(n).replace('/', "-")
        )
    }
}

fn load_project(p: &mut Project, ctx: &Ctx) {
    let pf: ProjectFile = match read_toml(&p.file) {
        Ok(f) => f,
        Err(e) => {
            p.error = Some(format!("{e:#}"));
            return;
        }
    };
    let base = parent(&p.file);
    let mut seen = HashSet::new();
    for e in pf.repos {
        let mut r = Repo {
            id: format!("{}/{}", p.name, e.name),
            path: resolve(base, &e.path),
            name: e.name,
            agents: Vec::new(),
            error: None,
        };
        r.error = name_error("repo", &r.name, &mut seen);
        if r.error.is_none()
            && let Err(e) = load_repo(&mut r, &p.name, ctx)
        {
            r.error = Some(format!("{e:#}"));
        }
        p.repos.push(r);
    }
}

/// A repo's agents are built from the `agents.json` entries: clone of the type + name + repo path.
fn load_repo(r: &mut Repo, project: &str, ctx: &Ctx) -> Result<()> {
    if !r.path.is_dir() {
        bail!("the repo directory does not exist: {}", r.path.display());
    }
    let mut seen = HashSet::new();
    for e in ctx
        .entries
        .iter()
        .filter(|e| e.project == project && e.repo == r.name)
    {
        let mut a = match ctx.types.iter().find(|t| t.name == e.kind) {
            Some(t) => t.clone(),
            None => {
                // ponytail: empty type for an invalid agent, so it shows up in the tree.
                let mut a: Agent = toml::from_str("name = \"?\"").expect("minimal agent");
                a.errors = vec![format!("unknown type: '{}' (not in agents.toml)", e.kind)];
                a
            }
        };
        a.name = e.name.clone();
        a.id = format!("{}/{}", r.id, a.name);
        a.dir = r.path.clone();
        a.prompt = e.prompt.clone();
        validate(&mut a, &mut seen, ctx.mcp, ctx.skills);
        r.agents.push(a);
    }
    Ok(())
}

fn validate(a: &mut Agent, seen: &mut HashSet<String>, mcp: &McpMap, skills: &SkillMap) {
    let mut errs = std::mem::take(&mut a.errors);
    errs.extend(name_error("agent", &a.name, seen));
    if a.role.is_some() && a.role_file.is_some() {
        errs.push("only one of 'role' and 'role_file' may be set".into());
    }
    if let Some(p) = &a.role_path
        && !p.is_file()
    {
        errs.push(format!("role_file does not exist: {}", p.display()));
    }
    for m in &a.mcp {
        match mcp.get(m) {
            Some(v) => {
                a.mcp_servers.insert(m.clone(), v.clone());
            }
            None => errs.push(format!("unknown MCP: '{m}' (no [mcp.{m}] section)")),
        }
    }
    for s in &a.skills {
        match skills.get(s) {
            None => errs.push(format!("unknown skill: '{s}' (not under [skills])")),
            Some(dir) if !dir.join("SKILL.md").is_file() => errs.push(format!(
                "skill '{s}' directory has no SKILL.md: {}",
                dir.display()
            )),
            Some(dir) => {
                a.skill_dirs.insert(s.clone(), dir.clone());
            }
        }
    }
    a.errors = errs;
}

/// Expands `~` and environment variables.
pub fn expand(p: &str) -> PathBuf {
    PathBuf::from(
        shellexpand::full(p)
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| shellexpand::tilde(p).into_owned()),
    )
}

/// Expands, then resolves a relative path against `base` (without `.` components).
pub fn resolve(base: &Path, p: &str) -> PathBuf {
    base.join(expand(p)).components().collect()
}

/// For display: the home directory as `~`.
pub fn pretty(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) => Path::new("~").join(rest).display().to_string(),
        Err(_) => p.display().to_string(),
    }
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// `$XDG_CONFIG_HOME/agenthome/projects.toml`, default `~/.config/agenthome/projects.toml` (on macOS too).
pub fn default_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("agenthome/projects.toml")
}

/// The types file: next to `projects.toml`.
pub fn types_path(config: &Path) -> PathBuf {
    parent(config).join("agents.toml")
}

/// `$XDG_STATE_HOME/agenthome`, default `~/.local/state/agenthome`.
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join("agenthome")
}

#[cfg(test)]
pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("agenthome-{tag}-{}", std::process::id()))
    }

    #[test]
    fn loads_tree() {
        let base = tmp("cfg");
        write(
            &base.join("projects.toml"),
            r#"
[settings]
editor = "hx"

[[project]]
name = "shop"
file = "shop.toml"

[[project]]
name = "gone"
file = "missing.toml"

[[project]]
name = "shop"
file = "shop.toml"
"#,
        );
        write(
            &base.join("agents.toml"),
            r#"
[[type]]
name = "dev"
role_file = "roles/dev.md"
mcp = ["gh", "pg"]
skills = ["rev"]

[[type]]
name = "broken"
mcp = ["x"]

[mcp.gh]
type = "http"
url = "https://gh"

[mcp.pg]
command = "npx"

[skills]
rev = "skills/rev"
"#,
        );
        write(&base.join("roles/dev.md"), "  You are a developer.\n");
        write(&base.join("skills/rev/SKILL.md"), "---\nname: rev\n---\n");
        write(
            &base.join("shop.toml"),
            r#"
[[repo]]
name = "be"
path = "./be"

[[repo]]
name = "nodir"
path = "missing"
"#,
        );
        std::fs::create_dir_all(base.join("be")).unwrap();
        let state = base.join("state/agents.json");
        write(
            &state,
            r#"[
 {"name":"dev","type":"dev","project":"shop","repo":"be"},
 {"name":"b","type":"broken","project":"shop","repo":"be"},
 {"name":"u","type":"missing","project":"shop","repo":"be"},
 {"name":"dev","type":"dev","project":"shop","repo":"be"}
]"#,
        );

        let cfg = Config::load_with(&base.join("projects.toml"), &state).unwrap();
        assert_eq!(cfg.settings.editor, "hx");
        assert_eq!(cfg.types.len(), 2);
        assert_eq!(cfg.projects.len(), 3);
        let shop = &cfg.projects[0];
        assert!(shop.error.is_none(), "{:?}", shop.error);
        assert!(cfg.projects[1].error.is_some());
        assert!(cfg.projects[2].error.is_some(), "duplicate project name");
        assert!(shop.repos[1].error.is_some(), "missing repo directory");

        let dev = cfg.agent("shop/be/dev").unwrap();
        assert!(dev.is_valid(), "{:?}", dev.errors);
        assert_eq!(dev.dir, base.join("be"));
        assert_eq!(dev.mcp_servers["gh"]["url"], "https://gh");
        assert_eq!(dev.skill_dirs["rev"], base.join("skills/rev"));
        assert_eq!(dev.role_text().unwrap().unwrap(), "You are a developer.");

        let agents = &shop.repos[0].agents;
        assert_eq!(agents.len(), 4);
        assert_eq!(agents[1].errors.len(), 1, "{:?}", agents[1].errors);
        assert!(
            agents[2].errors[0].contains("type"),
            "{:?}",
            agents[2].errors
        );
        assert!(!agents[3].is_valid(), "duplicate agent name");
        assert_eq!(cfg.session_name(dev), "agenthome-shop-be-dev");
        assert_eq!(cfg.instance_session(dev, 3), "agenthome-shop-be-dev~3");
        let (a, n) = cfg.instance("shop/be/dev~3").unwrap();
        assert_eq!((a.id.as_str(), n), ("shop/be/dev", 3));
        assert!(cfg.instance("shop/be/dev~x").is_err());

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(toml::from_str::<TypesFile>("[[type]]\nname='a'\nrol='typo'\n").is_err());
        assert!(
            toml::from_str::<TypesFile>("[[type]]\nname='a'\nworkdir='x'\n").is_err(),
            "workdir removed: the repo provides it"
        );
    }

    #[test]
    fn add_and_remove_agent() {
        let base = tmp("add");
        write(
            &base.join("projects.toml"),
            "[[project]]\nname = \"shop\"\nfile = \"shop.toml\"\n",
        );
        write(&base.join("agents.toml"), "[[type]]\nname = \"dev\"\n");
        write(
            &base.join("shop.toml"),
            "[[repo]]\nname = \"be\"\npath = \"./be\"\n",
        );
        std::fs::create_dir_all(base.join("be")).unwrap();
        let (p, s) = (base.join("projects.toml"), base.join("state/agents.json"));
        let load = || Config::load_with(&p, &s).unwrap();

        let cfg = load();
        assert_eq!(
            cfg.add_agent("shop/be", "dev", None, None).unwrap(),
            "shop/be/dev"
        );
        assert!(
            cfg.add_agent("shop/be", "dev", None, None).is_err(),
            "duplicate name"
        );
        assert!(
            cfg.add_agent("shop/be", "missing", None, None).is_err(),
            "unknown type"
        );
        assert!(
            cfg.add_agent("shop/xx", "dev", None, None).is_err(),
            "unknown repo"
        );
        assert!(
            cfg.add_agent("shop/be", "dev", Some("bad name"), None)
                .is_err()
        );
        cfg.add_agent("shop/be", "dev", Some("dev2"), Some(" asd "))
            .unwrap();

        let cfg = load();
        assert_eq!(cfg.agents().count(), 2);
        assert_eq!(
            cfg.agent("shop/be/dev2").unwrap().prompt.as_deref(),
            Some("asd")
        );
        assert_eq!(cfg.agent("shop/be/dev").unwrap().prompt, None);
        cfg.remove_agent("shop/be/dev").unwrap();
        let cfg = load();
        assert_eq!(cfg.agents().count(), 1);
        assert!(cfg.remove_agent("shop/be/dev").is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
