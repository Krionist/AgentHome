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
    /// `prompt` is a task text given by the caller (not the stored first prompt): it is passed even
    /// when a saved session is resumed. Loading leaves it false.
    #[serde(skip)]
    pub prompt_is_task: bool,
    pub editor: Option<String>,
    pub editor_gui: Option<bool>,
    /// true: only the MCPs listed here are loaded (`--strict-mcp-config`).
    #[serde(default = "default_true")]
    pub strict_mcp: bool,

    /// `project/repo/agent`, or `project/agent` for a project-level agent.
    #[serde(skip)]
    pub id: String,
    /// Resolved working directory.
    #[serde(skip)]
    pub dir: PathBuf,
    /// Project-level agents only: repo directories outside `dir`, passed as `--add-dir`.
    #[serde(skip)]
    pub extra_dirs: Vec<PathBuf>,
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
    /// Project-level agents (no repo).
    pub agents: Vec<Agent>,
    /// Working directory of the project-level agents.
    pub dir: PathBuf,
    /// Set if the project file cannot be loaded (its repos and agents are empty then).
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
    /// The `projects.toml` this config was loaded from (passed to the agents' channel MCP).
    pub path: PathBuf,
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
    /// Working directory of the project-level agents (relative to the project file).
    path: Option<String>,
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
                    agents: Vec::new(),
                    dir: PathBuf::new(),
                    error: None,
                };
                p.dir = parent(&p.file).to_path_buf();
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
            path: path.to_path_buf(),
            state_file: state_file.to_path_buf(),
        })
    }

    /// All agents: per project the project-level ones, then the repos' ones.
    pub fn agents(&self) -> impl Iterator<Item = &Agent> {
        self.projects.iter().flat_map(|p| {
            p.agents
                .iter()
                .chain(p.repos.iter().flat_map(|r| &r.agents))
        })
    }

    /// Id format decides the level: `project/agent` (2 parts) or `project/repo/agent` (3 parts).
    pub fn agent(&self, id: &str) -> Result<&Agent> {
        match self.agents().find(|a| a.id == id) {
            Some(a) => Ok(a),
            None => bail!("no such agent: {id} (format: project/agent or project/repo/agent)"),
        }
    }

    /// `project/repo/agent[~N]` or `project/agent[~N]` → (agent, instance).
    pub fn instance(&self, id: &str) -> Result<(&Agent, u32)> {
        match id.split_once('~') {
            None => Ok((self.agent(id)?, 1)),
            Some((base, n)) => match n.parse() {
                Ok(n) if n >= 1 => Ok((self.agent(base)?, n)),
                _ => bail!("invalid instance number: {id}"),
            },
        }
    }

    /// New agent from the given type; the name defaults to the type name. `scope` is a project
    /// (`project`: project-level agent) or a repo (`project/repo`). Names are unique within the scope.
    /// Writes `agents.json`; `Config` is not updated (must be reloaded). Returns the id.
    pub fn add_agent(
        &self,
        scope: &str,
        kind: &str,
        name: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<String> {
        let (project, repo) = match scope.split_once('/') {
            Some((p, r)) => (p, Some(r)),
            None => (scope, None),
        };
        let ok = self.projects.iter().any(|p| {
            p.name == project
                && match repo {
                    None => p.error.is_none(),
                    Some(r) => p.repos.iter().any(|x| x.name == r && x.error.is_none()),
                }
        });
        if !ok {
            bail!("no such (valid) project or repo: {scope} (format: project or project/repo)");
        }
        if !self.types.iter().any(|t| t.name == kind) {
            bail!("no such type: {kind} (see agents.toml)");
        }
        let name = name.unwrap_or(kind);
        let mut entries = store::load(&self.state_file)?;
        let mut seen: HashSet<String> = entries
            .iter()
            .filter(|e| e.project == project && e.repo.as_deref() == repo)
            .map(|e| e.name.clone())
            .collect();
        if let Some(e) = name_error("agent", name, &mut seen) {
            bail!("{e}");
        }
        entries.push(Entry {
            name: name.into(),
            kind: kind.into(),
            project: project.into(),
            repo: repo.map(String::from),
            prompt: prompt
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(String::from),
        });
        store::save(&self.state_file, &entries)?;
        Ok(format!("{scope}/{name}"))
    }

    /// Deletes the agent (`project/repo/agent` or `project/agent`) from `agents.json`.
    /// Does not stop running instances.
    pub fn remove_agent(&self, id: &str) -> Result<()> {
        let parts: Vec<&str> = id.split('/').collect();
        let (project, repo, name) = match parts[..] {
            [p, n] => (p, None, n),
            [p, r, n] => (p, Some(r), n),
            _ => bail!("invalid agent: {id} (format: project/agent or project/repo/agent)"),
        };
        let mut entries = store::load(&self.state_file)?;
        let before = entries.len();
        entries.retain(|e| !(e.project == project && e.repo.as_deref() == repo && e.name == name));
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
    let paths: Vec<PathBuf> = p.repos.iter().map(|r| r.path.clone()).collect();
    p.dir = match &pf.path {
        Some(d) => resolve(base, d),
        None => common_parent(&paths).unwrap_or_else(|| base.to_path_buf()),
    };
    let extra: Vec<PathBuf> = paths
        .into_iter()
        .filter(|d| d.is_dir() && *d != p.dir)
        .collect();
    let mut seen = HashSet::new();
    for e in ctx
        .entries
        .iter()
        .filter(|e| e.project == p.name && e.repo.is_none())
    {
        let mut a = build_agent(e, &format!("{}/{}", p.name, e.name), &p.dir, &mut seen, ctx);
        a.extra_dirs = extra.clone();
        p.agents.push(a);
    }
}

/// Working directory of a project without a `path`: the repo path itself for one repo, otherwise
/// the nearest common parent directory (by path components). `None`: no repos, or only `/` in common.
fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let (first, rest) = paths.split_first()?;
    if rest.is_empty() {
        return Some(first.clone());
    }
    let mut common: Vec<_> = first.parent()?.components().collect();
    for p in rest {
        let n = common
            .iter()
            .zip(p.parent()?.components())
            .take_while(|(a, b)| *a == b)
            .count();
        common.truncate(n);
    }
    let dir: PathBuf = common.into_iter().collect();
    (dir.components().count() > 1).then_some(dir)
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
        .filter(|e| e.project == project && e.repo.as_deref() == Some(r.name.as_str()))
    {
        let a = build_agent(e, &format!("{}/{}", r.id, e.name), &r.path, &mut seen, ctx);
        r.agents.push(a);
    }
    Ok(())
}

/// Agent from an `agents.json` entry: clone of the type + name + id + working directory.
fn build_agent(e: &Entry, id: &str, dir: &Path, seen: &mut HashSet<String>, ctx: &Ctx) -> Agent {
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
    a.id = id.to_string();
    a.dir = dir.to_path_buf();
    a.prompt = e.prompt.clone();
    validate(&mut a, seen, ctx.mcp, ctx.skills);
    a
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

/// Tab completion of a typed path: the input extended by the matches' common prefix (a lone
/// directory match gets a trailing `/`), plus the matching names (dirs with `/`) when several.
/// Hidden entries only match a prefix starting with `.`.
pub fn complete_path(input: &str, dirs_only: bool) -> (String, Vec<String>) {
    if input == "~" {
        return ("~/".into(), Vec::new());
    }
    let (head, prefix) = match input.rfind('/') {
        Some(i) => input.split_at(i + 1),
        None => ("", input),
    };
    let dir = if head.is_empty() {
        PathBuf::from(".")
    } else {
        expand(head)
    };
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return (input.into(), Vec::new());
    };
    let mut m: Vec<(String, bool)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let is_dir = e.path().is_dir();
            let hidden_ok = prefix.starts_with('.') || !name.starts_with('.');
            (name.starts_with(prefix) && hidden_ok && (is_dir || !dirs_only))
                .then_some((name, is_dir))
        })
        .collect();
    m.sort();
    match m.as_slice() {
        [] => (input.into(), Vec::new()),
        [(n, d)] => (
            format!("{head}{n}{}", if *d { "/" } else { "" }),
            Vec::new(),
        ),
        [(first, _), rest @ ..] => {
            let mut len = rest.iter().fold(first.len(), |l, (n, _)| {
                first
                    .bytes()
                    .zip(n.bytes())
                    .take(l)
                    .take_while(|(a, b)| a == b)
                    .count()
            });
            while !first.is_char_boundary(len) {
                len -= 1;
            }
            let names = m
                .iter()
                .map(|(n, d)| format!("{n}{}", if *d { "/" } else { "" }))
                .collect();
            (format!("{head}{}", &first[..len]), names)
        }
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

/// Default config files (`defaults/`), written on first run.
const DEFAULTS: [(&str, &str); 3] = [
    ("projects.toml", include_str!("../defaults/projects.toml")),
    ("agents.toml", include_str!("../defaults/agents.toml")),
    ("prompts.toml", include_str!("../defaults/prompts.toml")),
];

/// Writes the default config files next to `config` (a `projects.toml` path) that do not exist
/// yet; existing files are never touched. Returns the names of the files it created.
pub fn write_defaults(config: &Path) -> Result<Vec<&'static str>> {
    let dir = parent(config);
    let mut created = Vec::new();
    for (name, text) in DEFAULTS {
        let p = dir.join(name);
        if p.exists() {
            continue;
        }
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        std::fs::write(&p, text).with_context(|| format!("cannot write {}", p.display()))?;
        created.push(name);
    }
    Ok(created)
}

/// A TOML string literal (quoted, escaped).
fn toml_str(s: &str) -> String {
    toml::Value::String(s.into()).to_string()
}

/// An existing directory typed by the user (`~` allowed), as an absolute path.
fn existing_dir(dir: &str) -> Result<PathBuf> {
    let p = expand(dir.trim());
    match std::fs::canonicalize(&p) {
        Ok(p) if p.is_dir() => Ok(p),
        _ => bail!("not a directory: {}", p.display()),
    }
}

/// Appends `text` to `path` (a newline first if the file does not end with one).
fn append(path: &Path, text: &str) -> Result<()> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let sep = if old.is_empty() || old.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(path, format!("{old}{sep}{text}"))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Adds a project to `projects.toml` (`config`): its project file is `projects/<name>.toml` next to it,
/// with `path = <dir>` (the project agents' working directory). Returns the project file.
pub fn add_project(config: &Path, name: &str, dir: &str) -> Result<PathBuf> {
    let raw: ProjectsFile = read_toml(config)?;
    let mut seen: HashSet<String> = raw.projects.into_iter().map(|p| p.name).collect();
    if let Some(e) = name_error("project", name, &mut seen) {
        bail!("{e}");
    }
    let dir = existing_dir(dir)?;
    let rel = format!("projects/{name}.toml");
    let file = parent(config).join(&rel);
    if file.exists() {
        bail!("{} already exists", file.display());
    }
    std::fs::create_dir_all(parent(&file))?;
    std::fs::write(
        &file,
        format!(
            "# Project '{name}'. `path`: working directory of the project agents.\npath = {}\n",
            toml_str(&dir.to_string_lossy())
        ),
    )
    .with_context(|| format!("cannot write {}", file.display()))?;
    append(
        config,
        &format!(
            "\n[[project]]\nname = {}\nfile = {}\n",
            toml_str(name),
            toml_str(&rel)
        ),
    )?;
    Ok(file)
}

/// Adds a repo (`[[repo]]` with an absolute path) to a project file.
pub fn add_repo(project_file: &Path, name: &str, dir: &str) -> Result<()> {
    let raw: ProjectFile = read_toml(project_file)?;
    let mut seen: HashSet<String> = raw.repos.into_iter().map(|r| r.name).collect();
    if let Some(e) = name_error("repo", name, &mut seen) {
        bail!("{e}");
    }
    let dir = existing_dir(dir)?;
    append(
        project_file,
        &format!(
            "\n[[repo]]\nname = {}\npath = {}\n",
            toml_str(name),
            toml_str(&dir.to_string_lossy())
        ),
    )
}

/// The types file: next to `projects.toml`.
pub fn types_path(config: &Path) -> PathBuf {
    parent(config).join("agents.toml")
}

/// The predefined prompts file: next to `projects.toml`.
pub fn prompts_path(config: &Path) -> PathBuf {
    parent(config).join("prompts.toml")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    pub name: String,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptsFile {
    #[serde(default, rename = "prompt")]
    prompts: Vec<Prompt>,
}

/// `[[prompt]]` entries (name + text) of `prompts.toml`; a missing file means none.
pub fn load_prompts(path: &Path) -> Result<Vec<Prompt>> {
    if !path.exists() {
        return Ok(vec![]);
    }
    Ok(read_toml::<PromptsFile>(path)?.prompts)
}

#[cfg(test)]
thread_local! {
    /// Per-thread state dir for tests (tests run in parallel, so no env var).
    pub static STATE_DIR_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// `$XDG_STATE_HOME/agenthome`, default `~/.local/state/agenthome`.
pub fn state_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = STATE_DIR_OVERRIDE.with(|o| o.borrow().clone()) {
        return p;
    }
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
    #[test]
    fn prompts_file_parses() {
        let f = std::env::temp_dir().join(format!("agenthome-prompts-{}.toml", std::process::id()));
        assert!(super::load_prompts(&f).unwrap().is_empty());
        super::write(&f, "[[prompt]]\nname = \"a\"\ntext = \"do x\"\n");
        let p = super::load_prompts(&f).unwrap();
        assert_eq!((p[0].name.as_str(), p[0].text.as_str()), ("a", "do x"));
        super::write(&f, "[[prompt]]\nname = \"a\"\n");
        assert!(super::load_prompts(&f).is_err());
        std::fs::remove_file(&f).unwrap();
    }

    #[test]
    fn defaults_load_and_never_overwrite() {
        let base = std::env::temp_dir().join(format!("agenthome-defaults-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cfg_path = base.join("cfg/projects.toml");
        super::write(&base.join("cfg/prompts.toml"), "# mine\n");
        let created = super::write_defaults(&cfg_path).unwrap();
        assert_eq!(created, ["projects.toml", "agents.toml"]);
        assert_eq!(
            std::fs::read_to_string(base.join("cfg/prompts.toml")).unwrap(),
            "# mine\n"
        );
        assert!(super::write_defaults(&cfg_path).unwrap().is_empty());

        let cfg = super::Config::load_with(&cfg_path, &base.join("state/agents.json")).unwrap();
        assert!(cfg.projects.is_empty());
        assert!(
            cfg.types
                .iter()
                .any(|t| t.name == "orchestrator" && t.mcp == ["agenthome"])
        );
        let p = base.join("p.toml");
        super::write(&p, super::DEFAULTS[2].1);
        assert!(super::load_prompts(&p).unwrap().len() > 3);
        std::fs::remove_dir_all(&base).unwrap();
    }

    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("agenthome-{tag}-{}", std::process::id()))
    }

    #[test]
    fn completes_paths() {
        let base = tmp("complete");
        for d in ["code/api", "code/app", "code/web", "code/.git"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        write(&base.join("code/apx.txt"), "");
        let b = base.display().to_string();
        let c = |s: &str, dirs| complete_path(&format!("{b}/{s}"), dirs);
        assert_eq!(c("co", true), (format!("{b}/code/"), vec![]));
        assert_eq!(c("code/w", true), (format!("{b}/code/web/"), vec![]));
        // Several: the common prefix and the names; files only when not dirs-only.
        assert_eq!(
            c("code/a", true),
            (format!("{b}/code/ap"), vec!["api/".into(), "app/".into()])
        );
        assert_eq!(c("code/apx", false), (format!("{b}/code/apx.txt"), vec![]));
        assert_eq!(c("code/apx", true).1.len(), 0);
        // Hidden entries only with a dot prefix; no match leaves the input.
        assert_eq!(c("code/", true).1, vec!["api/", "app/", "web/"]);
        assert_eq!(c("code/.g", true).0, format!("{b}/code/.git/"));
        assert_eq!(c("nope/x", true), (format!("{b}/nope/x"), vec![]));
        assert_eq!(complete_path("~", true).0, "~/");
        std::fs::remove_dir_all(&base).unwrap();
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

    fn pb(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn common_parent_cases() {
        assert_eq!(common_parent(&[]), None);
        assert_eq!(
            common_parent(&pb(&["/code/shop-be"])),
            Some("/code/shop-be".into()),
            "one repo: its own directory"
        );
        assert_eq!(
            common_parent(&pb(&["/code/shop/be", "/code/shop/web"])),
            Some("/code/shop".into())
        );
        assert_eq!(
            common_parent(&pb(&["/code/a/x", "/code/b/y", "/code/b/z"])),
            Some("/code".into())
        );
        assert_eq!(
            common_parent(&pb(&["/code/shop/be", "/code/shop/be/sub"])),
            Some("/code/shop".into())
        );
        assert_eq!(
            common_parent(&pb(&["/a/x", "/b/y"])),
            None,
            "only `/` in common"
        );
        assert_eq!(common_parent(&pb(&["/a", "/b"])), None);
    }

    #[test]
    fn project_level_agents() {
        let base = tmp("proj");
        write(
            &base.join("projects.toml"),
            "[[project]]\nname = \"p\"\nfile = \"p.toml\"\n\n[[project]]\nname = \"q\"\nfile = \"q.toml\"\n\n[[project]]\nname = \"e\"\nfile = \"e.toml\"\n",
        );
        write(&base.join("agents.toml"), "[[type]]\nname = \"dev\"\n");
        write(
            &base.join("p.toml"),
            "[[repo]]\nname = \"r\"\npath = \"./code/r\"\n\n[[repo]]\nname = \"s\"\npath = \"./code/s\"\n",
        );
        write(
            &base.join("q.toml"),
            "path = \"work\"\n[[repo]]\nname = \"r\"\npath = \"./code/r\"\n",
        );
        write(&base.join("e.toml"), "");
        for d in ["code/r", "code/s", "work"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let (p, s) = (base.join("projects.toml"), base.join("state/agents.json"));
        // old format (repo field) + a project-level entry (no repo field)
        write(
            &s,
            r#"[
 {"name":"a","type":"dev","project":"p","repo":"r"},
 {"name":"a","type":"dev","project":"p"},
 {"name":"b","type":"dev","project":"q"}
]"#,
        );
        let cfg = Config::load_with(&p, &s).unwrap();
        assert_eq!(cfg.agents().count(), 3);
        let pa = cfg.agent("p/a").unwrap();
        assert_eq!(pa.dir, base.join("code"), "common parent of the repos");
        assert_eq!(
            pa.extra_dirs,
            vec![base.join("code/r"), base.join("code/s")]
        );
        assert_eq!(cfg.projects[0].dir, base.join("code"));
        let ra = cfg.agent("p/r/a").unwrap();
        assert_eq!(ra.dir, base.join("code/r"));
        assert!(ra.extra_dirs.is_empty());
        let qb = cfg.agent("q/b").unwrap();
        assert_eq!(qb.dir, base.join("work"), "explicit path");
        assert_eq!(qb.extra_dirs, vec![base.join("code/r")]);
        assert_eq!(
            cfg.projects[2].dir, base,
            "no repos: project file directory"
        );
        assert_eq!(cfg.session_name(pa), "agenthome-p-a");
        let (a, n) = cfg.instance("p/a~2").unwrap();
        assert_eq!((a.id.as_str(), n), ("p/a", 2));

        assert_eq!(cfg.add_agent("p", "dev", Some("c"), None).unwrap(), "p/c");
        assert!(
            cfg.add_agent("p", "dev", Some("a"), None).is_err(),
            "dup in scope"
        );
        cfg.add_agent("p/r", "dev", Some("c"), None).unwrap();
        assert!(cfg.add_agent("zz", "dev", None, None).is_err());
        assert!(cfg.add_agent("p/zz", "dev", None, None).is_err());
        let cfg = Config::load_with(&p, &s).unwrap();
        assert_eq!(cfg.agents().count(), 5);
        cfg.remove_agent("p/a").unwrap();
        let cfg = Config::load_with(&p, &s).unwrap();
        assert!(cfg.agent("p/a").is_err());
        assert!(cfg.agent("p/r/a").is_ok(), "repo-level one stays");
        assert!(cfg.remove_agent("p/a").is_err());
        assert!(cfg.remove_agent("a/b/c/d").is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
