# Központi agent-típusok Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Az agentek típusai egy központi `agents.toml`-ban élnek; az agenteket (típus + repó + név) a TUI/CLI hozza létre, és egy state fájlban (`agents.json`) maradnak meg. A repókból eltűnik a `.agenthome/`.

**Architecture:** A `config::Agent` struct marad a feloldott agent (a `launch`, `tmux`, `ui` nem változik a mezők szintjén). A `[[type]]` bejegyzések ugyanerre a structra deserializálnak; egy agent = a típus klónja + név + repó útvonal. Az `agents.json` bejegyzéseit új `store.rs` kezeli, a `Config::add_agent`/`remove_agent` írja.

**Tech Stack:** Rust 2024, serde, serde_json, toml, clap, ratatui/crossterm (új függőség nincs).

**Spec:** `docs/superpowers/specs/2026-12-05-central-agent-types-design.md`

**Megjegyzés:** a munkafában már van el nem commitolt MVP-módosítás (`src/*.rs`, `README.md`, `examples/`). A commit-lépések `git add <fájl>`-t használnak, így az is bekerül a commitba. Ha ezt külön akarod, commitold előbb az alapállapotot.

---

## Fájlok

| Fájl | Változás |
|---|---|
| `src/store.rs` | új: `Entry`, `load`, `save` (`agents.json`) |
| `src/config.rs` | típusok + state betöltése, `add_agent`, `remove_agent`, `types_path`; repó-szintű betöltés törlése |
| `src/launch.rs` | `stop_all` |
| `src/editor.rs` | `open_file` (agents.toml megnyitása), kis refaktor |
| `src/main.rs` | `mod store;`, `add` és `rm` parancs |
| `src/app.rs`, `src/ui.rs` | `a` / `d` / `E` billentyűk, létrehozó popup |
| `examples/`, `README.md`, `.agenthome/` | új konfig példa, dokumentáció, törlés |

---

### Task 1: `store.rs` (agents.json)

**Files:**
- Create: `src/store.rs`
- Modify: `src/main.rs:1-6` (`mod store;`)

- [ ] **Step 1: Írd meg a fájlt a teszttel együtt**

```rust
//! A TUI/CLI által létrehozott agentek: `~/.local/state/agenthome/agents.json`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub project: String,
    pub repo: String,
}

/// Hiányzó fájl = üres lista.
pub fn load(path: &Path) -> Result<Vec<Entry>> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("hibás: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("nem olvasható: {}", path.display())),
    }
}

// ponytail: nem atomi írás; egy felhasználó, egy TUI. Ha párhuzamos írás lesz, tmp fájl + rename.
pub fn save(path: &Path, entries: &[Entry]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(entries)?)
        .with_context(|| format!("nem írható: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_missing() {
        let dir = std::env::temp_dir().join(format!("agenthome-store-{}", std::process::id()));
        let f = dir.join("sub/agents.json");
        assert!(load(&f).unwrap().is_empty(), "hiányzó fájl = üres");
        let e = Entry {
            name: "dev".into(),
            kind: "dev".into(),
            project: "shop".into(),
            repo: "be".into(),
        };
        save(&f, std::slice::from_ref(&e)).unwrap();
        assert_eq!(load(&f).unwrap(), vec![e]);
        assert!(std::fs::read_to_string(&f).unwrap().contains("\"type\""));
        std::fs::write(&f, "nem json").unwrap();
        assert!(load(&f).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
```

- [ ] **Step 2: Add hozzá a modult**

`src/main.rs` elejére (`mod launch;` és `mod tmux;` közé):

```rust
mod store;
```

- [ ] **Step 3: Futtasd**

Run: `cargo test store -- --nocapture`
Expected: `store::tests::roundtrip_and_missing ... ok` (dead_code figyelmeztetés a `store` függvényekre még rendben van, a Task 2 használja őket)

- [ ] **Step 4: Commit**

```bash
git add src/store.rs src/main.rs
git commit -m "feat: agents.json store" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Típusok és state betöltése a `config.rs`-ben

**Files:**
- Modify: `src/config.rs` (modul doc, `Agent`, `Config`, `ProjectsFile`, `AgentsFile`, `load*`, `validate`, tesztek)

- [ ] **Step 1: Cseréld le a `loads_tree` és `rejects_unknown_fields` tesztet (ezek még nem fordulnak)**

A `mod tests` teljes tartalma:

```rust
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
name = "hianyzik"
file = "nincs.toml"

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
        write(&base.join("roles/dev.md"), "  Fejlesztő vagy.\n");
        write(&base.join("skills/rev/SKILL.md"), "---\nname: rev\n---\n");
        write(
            &base.join("shop.toml"),
            r#"
[[repo]]
name = "be"
path = "./be"

[[repo]]
name = "nodir"
path = "nincs"
"#,
        );
        std::fs::create_dir_all(base.join("be")).unwrap();
        let state = base.join("state/agents.json");
        write(
            &state,
            r#"[
 {"name":"dev","type":"dev","project":"shop","repo":"be"},
 {"name":"b","type":"broken","project":"shop","repo":"be"},
 {"name":"u","type":"nincs","project":"shop","repo":"be"},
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
        assert!(cfg.projects[2].error.is_some(), "duplikált projektnév");
        assert!(shop.repos[1].error.is_some(), "hiányzó repó mappa");

        let dev = cfg.agent("shop/be/dev").unwrap();
        assert!(dev.is_valid(), "{:?}", dev.errors);
        assert_eq!(dev.dir, base.join("be"));
        assert_eq!(dev.mcp_servers["gh"]["url"], "https://gh");
        assert_eq!(dev.skill_dirs["rev"], base.join("skills/rev"));
        assert_eq!(dev.role_text().unwrap().unwrap(), "Fejlesztő vagy.");

        let agents = &shop.repos[0].agents;
        assert_eq!(agents.len(), 4);
        assert_eq!(agents[1].errors.len(), 1, "{:?}", agents[1].errors);
        assert!(agents[2].errors[0].contains("típus"), "{:?}", agents[2].errors);
        assert!(!agents[3].is_valid(), "duplikált agentnév");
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
            "a workdir megszűnt: a repó adja"
        );
    }
}
```

- [ ] **Step 2: Futtasd, hogy elbukjon**

Run: `cargo test config 2>&1 | tail -15`
Expected: fordítási hiba (`load_with`, `TypesFile`, `types` nem létezik)

- [ ] **Step 3: Módosítsd a `config.rs`-t**

3a. Modul doc (1. sor) és import:

```rust
//! Konfig: `projects.toml` → projektfájlok; `agents.toml` (típusok) + `agents.json` (létrehozott agentek).

use crate::store::{self, Entry};
use anyhow::{Context, Result, bail};
```
(a régi `use anyhow::...;` sort cseréld erre a két sorra)

3b. `Agent`: töröld a `workdir` mezőt a doc-kommentjével együtt, és a `role_file` doc legyen:

```rust
    /// Relatív az `agents.toml` mappájához.
    pub role_file: Option<String>,
```
A `/// \`projekt/repo/agent\`` doc mellé: az `Agent` ezentúl a típus klónja (`[[type]]` deserializál bele).

3c. `Config` struct:

```rust
pub struct Config {
    pub settings: Settings,
    pub projects: Vec<Project>,
    /// Az `agents.toml` típusai (az `Agent` struct, még repó nélkül).
    pub types: Vec<Agent>,
    state_file: PathBuf,
}
```

3d. `ProjectsFile`: töröld a `mcp` és `skills` mezőt. `AgentsFile` helyett:

```rust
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

/// Betöltéshez szükséges, mindenhol ugyanaz.
struct Ctx<'a> {
    types: &'a [Agent],
    entries: &'a [Entry],
    mcp: &'a McpMap,
    skills: &'a SkillMap,
}
```

3e. A `Config::load` helyére (az `impl Config` elején):

```rust
    /// Betölti a teljes fát. A `projects.toml`, az `agents.toml` és az `agents.json` hibája fatális,
    /// a többi a fa adott szintjére kerül.
    pub fn load(path: &Path) -> Result<Config> {
        Self::load_with(path, &state_dir().join("agents.json"))
    }

    fn load_with(path: &Path, state_file: &Path) -> Result<Config> {
        let raw: ProjectsFile = read_toml(path)?;
        if raw.settings.tmux_prefix.trim().is_empty() {
            bail!("settings.tmux_prefix nem lehet üres");
        }
        let base = parent(path);
        let types_file = types_path(path);
        let tf: TypesFile = read_toml(&types_file)?;
        let tdir = parent(&types_file);
        let skills = resolve_skills(tdir, tf.skills);
        let mut types = tf.types;
        let mut seen = HashSet::new();
        for t in &mut types {
            if let Some(e) = name_error("típus", &t.name, &mut seen) {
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
                p.error = name_error("projekt", &p.name, &mut seen);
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
            state_file: state_file.to_path_buf(),
        })
    }
```

3f. `load_project`, `load_repo`, `validate` helyére (a `skills` fa a `Ctx`-ben van):

```rust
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
        r.error = name_error("repó", &r.name, &mut seen);
        if r.error.is_none()
            && let Err(e) = load_repo(&mut r, &p.name, ctx)
        {
            r.error = Some(format!("{e:#}"));
        }
        p.repos.push(r);
    }
}

/// A repó agentjei az `agents.json` bejegyzéseiből épülnek: típus klónja + név + a repó útvonala.
fn load_repo(r: &mut Repo, project: &str, ctx: &Ctx) -> Result<()> {
    if !r.path.is_dir() {
        bail!("a repó mappája nem létezik: {}", r.path.display());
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
                // ponytail: üres típus a hibás agentnek, hogy a fában látszódjon.
                let mut a: Agent = toml::from_str("name = \"?\"").expect("minimális agent");
                a.errors = vec![format!("ismeretlen típus: '{}' (nincs az agents.toml-ban)", e.kind)];
                a
            }
        };
        a.name = e.name.clone();
        a.id = format!("{}/{}", r.id, a.name);
        a.dir = r.path.clone();
        validate(&mut a, &mut seen, ctx.mcp, ctx.skills);
        r.agents.push(a);
    }
    Ok(())
}

fn validate(a: &mut Agent, seen: &mut HashSet<String>, mcp: &McpMap, skills: &SkillMap) {
    let mut errs = std::mem::take(&mut a.errors);
    errs.extend(name_error("agent", &a.name, seen));
    if a.role.is_some() && a.role_file.is_some() {
        errs.push("a 'role' és 'role_file' közül csak egy adható meg".into());
    }
    // a további ellenőrzések (role_path, mcp, skills) változatlanok, csak a `a.dir` ellenőrzés törölve
```
A `validate` többi része (a `role_path`, `mcp`, `skills` ciklusok és a `a.errors = errs;`) marad úgy, ahogy van; csak a `if !a.dir.is_dir() {…}` blokk törlődik (a repó mappáját a `load_repo` már ellenőrizte), a függvény eleje pedig a fenti `let mut errs = std::mem::take(...)`.

3g. `default_config_path` mellé:

```rust
/// A típusok fájlja: a `projects.toml` mellett.
pub fn types_path(config: &Path) -> PathBuf {
    parent(config).join("agents.toml")
}
```

- [ ] **Step 4: Futtasd**

Run: `cargo test config 2>&1 | tail -15`
Expected: `loads_tree ... ok`, `rejects_unknown_fields ... ok`. (A `loads_tree`-ben az agents[1] `broken` típus pontosan 1 hibát ad: ismeretlen MCP `x`.)

Ha egy másik teszt (launch) törik a `workdir`/`.agenthome` miatt, javítsd ott a fixture-t ugyanígy (típus + `agents.json`).

- [ ] **Step 5: Commit**

```bash
git add src/config.rs
git commit -m "feat: típusok az agents.toml-ból, agentek az agents.json-ból" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 3: `add_agent` / `remove_agent`

**Files:**
- Modify: `src/config.rs` (`impl Config`, `mod tests`)

- [ ] **Step 1: Írd meg a tesztet** (a `mod tests`-be, a `rejects_unknown_fields` után)

```rust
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
        assert_eq!(cfg.add_agent("shop/be", "dev", None).unwrap(), "shop/be/dev");
        assert!(cfg.add_agent("shop/be", "dev", None).is_err(), "duplikált név");
        assert!(cfg.add_agent("shop/be", "nincs", None).is_err(), "ismeretlen típus");
        assert!(cfg.add_agent("shop/xx", "dev", None).is_err(), "ismeretlen repó");
        assert!(cfg.add_agent("shop/be", "dev", Some("bad name")).is_err());
        cfg.add_agent("shop/be", "dev", Some("dev2")).unwrap();

        let cfg = load();
        assert_eq!(cfg.agents().count(), 2);
        cfg.remove_agent("shop/be/dev").unwrap();
        let cfg = load();
        assert_eq!(cfg.agents().count(), 1);
        assert!(cfg.remove_agent("shop/be/dev").is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
```

- [ ] **Step 2: Futtasd, hogy elbukjon**

Run: `cargo test add_and_remove 2>&1 | tail -8`
Expected: fordítási hiba (`add_agent` nincs)

- [ ] **Step 3: Implementáció** (az `impl Config`-ba, a `session_name` elé)

```rust
    /// Új agent a repóhoz (`projekt/repo`), a megadott típusból; név alapból a típus neve.
    /// Az `agents.json`-t írja, a `Config` nem frissül (újra kell tölteni). Visszaadja az azonosítót.
    pub fn add_agent(&self, repo_id: &str, kind: &str, name: Option<&str>) -> Result<String> {
        let Some((project, repo)) = repo_id.split_once('/') else {
            bail!("érvénytelen repó: {repo_id} (formátum: projekt/repo)");
        };
        let repo_ok = self
            .projects
            .iter()
            .filter(|p| p.name == project)
            .flat_map(|p| &p.repos)
            .any(|r| r.name == repo && r.error.is_none());
        if !repo_ok {
            bail!("nincs ilyen (hibátlan) repó: {repo_id}");
        }
        if !self.types.iter().any(|t| t.name == kind) {
            bail!("nincs ilyen típus: {kind} (lásd: agents.toml)");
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
        });
        store::save(&self.state_file, &entries)?;
        Ok(format!("{repo_id}/{name}"))
    }

    /// Törli az agentet (`projekt/repo/agent`) az `agents.json`-ból. A futó példányokat nem állítja le.
    pub fn remove_agent(&self, id: &str) -> Result<()> {
        let Some((repo_id, name)) = id.rsplit_once('/') else {
            bail!("érvénytelen agent: {id} (formátum: projekt/repo/agent)");
        };
        let mut entries = store::load(&self.state_file)?;
        let before = entries.len();
        entries.retain(|e| !(format!("{}/{}", e.project, e.repo) == repo_id && e.name == name));
        if entries.len() == before {
            bail!("nincs ilyen agent: {id}");
        }
        store::save(&self.state_file, &entries)
    }
```

- [ ] **Step 4: Futtasd**

Run: `cargo test config 2>&1 | tail -8`
Expected: mindhárom config teszt `ok`

- [ ] **Step 5: Commit**

```bash
git add src/config.rs
git commit -m "feat: add_agent / remove_agent" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 4: CLI (`add`, `rm`) és `launch::stop_all`

**Files:**
- Modify: `src/launch.rs` (`stop` után)
- Modify: `src/main.rs` (`Cmd`, `run_cmd`)

- [ ] **Step 1: `stop_all` a `launch.rs`-be, a `stop` függvény után**

```rust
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
```

- [ ] **Step 2: Parancsok a `main.rs` `Cmd` enumjába** (a `Edit` után)

```rust
    /// Új agent egy repóhoz, egy típusból (típusok: agents.toml)
    Add {
        /// projekt/repo
        repo: String,
        /// Az agents.toml típusának neve
        #[arg(long = "type")]
        kind: String,
        /// Az agent neve (alapból a típus neve)
        #[arg(long)]
        name: Option<String>,
    },
    /// Agent törlése (a futó példányokat leállítja)
    Rm {
        /// projekt/repo/agent
        name: String,
    },
```

és a `run_cmd` matchbe (a `Cmd::Edit` ág után):

```rust
        Cmd::Add { repo, kind, name } => {
            let id = cfg.add_agent(&repo, &kind, name.as_deref())?;
            println!("'{id}' létrehozva (indítás: agenthome start {id})");
        }
        Cmd::Rm { name } => {
            launch::stop_all(&cfg, cfg.agent(&name)?)?;
            cfg.remove_agent(&name)?;
            println!("'{name}' törölve");
        }
```

- [ ] **Step 3: Kézi ellenőrzés temp konfiggal**

```bash
d=$(mktemp -d) && mkdir $d/repo
printf '[[project]]\nname="p"\nfile="p.toml"\n' > $d/projects.toml
printf '[[type]]\nname="dev"\nrole="Teszt"\n' > $d/agents.toml
printf '[[repo]]\nname="r"\npath="./repo"\n' > $d/p.toml
export XDG_STATE_HOME=$d/state
cargo run -q -- --config $d/projects.toml add p/r --type dev
cargo run -q -- --config $d/projects.toml list
cargo run -q -- --config $d/projects.toml start p/r/dev --dry-run
cargo run -q -- --config $d/projects.toml rm p/r/dev
cargo run -q -- --config $d/projects.toml list
```
Expected: `'p/r/dev' létrehozva …`; a `list` mutatja a `dev` agentet; a dry-run kiírja a `claude` parancsot `--append-system-prompt` `Teszt` értékkel, `cd` a repo mappába; `rm` után a `list` agent nélkül jelenik meg.

- [ ] **Step 4: Futtasd a teljes tesztkészletet**

Run: `cargo test 2>&1 | tail -5`
Expected: minden teszt `ok`

- [ ] **Step 5: Commit**

```bash
git add src/launch.rs src/main.rs
git commit -m "feat: add/rm parancs, stop_all" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 5: Editor `open_file` (agents.toml)

**Files:**
- Modify: `src/editor.rs` (teljes csere)

- [ ] **Step 1: Cseréld a fájl tartalmát**

```rust
//! Editor megnyitása az agent munkamappájában, illetve az `agents.toml`-ra.

use crate::config::{Agent, Config, EditorMode, Settings};
use crate::tmux;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::{Command, Stdio};

const GUI_EDITORS: &[&str] = &[
    "code", "codium", "cursor", "zed", "subl", "idea", "gedit", "kate", "windsurf",
];

fn editor_cmd(editor: &str) -> Result<Vec<String>> {
    let cmd: Vec<String> = editor.split_whitespace().map(str::to_string).collect();
    if cmd.is_empty() {
        bail!("az editor parancs üres");
    }
    Ok(cmd)
}

fn is_gui(prog: &str, explicit: Option<bool>) -> bool {
    explicit.unwrap_or_else(|| {
        let name = Path::new(prog)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        GUI_EDITORS.contains(&name)
    })
}

fn spawn_gui(cmd: &[String], dir: &Path) -> Result<()> {
    Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("nem indítható: {}", cmd[0]))?;
    Ok(())
}

/// Megnyitja az editort. Ha tmuxban nyílt meg, visszaadja a sessiont, amire át kell váltani.
pub fn open(cfg: &Config, agent: &Agent) -> Result<Option<String>> {
    let editor = agent.editor.as_deref().unwrap_or(&cfg.settings.editor);
    let mut cmd = editor_cmd(editor)?;
    cmd.push(".".into());
    let workdir = &agent.dir;
    if !workdir.is_dir() {
        bail!("a munkamappa nem létezik: {}", workdir.display());
    }

    if is_gui(&cmd[0], agent.editor_gui.or(cfg.settings.editor_gui)) {
        spawn_gui(&cmd, workdir)?;
        return Ok(None);
    }

    let session = cfg.session_name(agent);
    if tmux::has_session(&session) {
        match cfg.settings.editor_mode {
            EditorMode::Window => tmux::new_window(&session, workdir, "editor", &cmd)?,
            EditorMode::Split => tmux::split_window(&session, workdir, &cmd)?,
        }
        return Ok(Some(session));
    }

    // Az agent nem fut: külön editor session (ha már van, csak oda váltunk).
    let edit_session = format!("{session}-edit");
    if !tmux::has_session(&edit_session) {
        tmux::new_session(&edit_session, workdir, &cmd)?;
    }
    Ok(Some(edit_session))
}

/// Egy fájl (az `agents.toml`) megnyitása; a `Settings` külön jön, hogy hibás konfignál is működjön.
pub fn open_file(settings: &Settings, file: &Path) -> Result<Option<String>> {
    let mut cmd = editor_cmd(&settings.editor)?;
    cmd.push(file.display().to_string());
    let dir = file.parent().unwrap_or(Path::new("."));
    if is_gui(&cmd[0], settings.editor_gui) {
        spawn_gui(&cmd, dir)?;
        return Ok(None);
    }
    let session = format!("{}-edit-types", settings.tmux_prefix);
    if !tmux::has_session(&session) {
        tmux::new_session(&session, dir, &cmd)?;
    }
    Ok(Some(session))
}
```

- [ ] **Step 2: Fordítás**

Run: `cargo build 2>&1 | tail -5`
Expected: sikeres build (az `open_file` használatlan figyelmeztetés a Task 6-ig rendben)

- [ ] **Step 3: Commit**

```bash
git add src/editor.rs
git commit -m "feat: editor::open_file az agents.toml-hoz" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 6: TUI: `a`, `d`, `E` és a létrehozó popup

**Files:**
- Modify: `src/app.rs`
- Modify: `src/ui.rs`

- [ ] **Step 1: `app.rs`: típus és mezők**

Az import sorokba: `use crate::config::{Agent, Config, Settings, types_path};` (a `Settings` az `unwrap_or_default`-hoz kell), `use anyhow::{Result, anyhow};`.

A `Node` enum után:

```rust
/// Az „új agent” popup állapota: először típus, utána név.
pub struct Create {
    pub repo: String,
    pub types: Vec<String>,
    pub sel: usize,
    /// None: típusválasztás; Some: névbevitel.
    pub name: Option<String>,
}
```

Az `App` structba (a `confirm_stop` után) és a `new()`-ba:

```rust
    /// Az új agent popupja, ha nyitva van.
    pub creating: Option<Create>,
    /// A törlendő agent azonosítója, megerősítésre vár.
    pub confirm_delete: Option<String>,
```
```rust
            creating: None,
            confirm_delete: None,
```

- [ ] **Step 2: `app.rs`: segédfüggvények** (az `impl App`-ba, `info` után)

```rust
    /// Kijelöli az azonosítójú agent sorát (ha látszik).
    fn select_id(&mut self, id: &str) {
        if let Some(i) = self
            .rows()
            .iter()
            .position(|&r| self.node_instance_id(r).as_deref() == Some(id))
        {
            self.selected = i;
        }
    }

    fn on_create_key(&mut self, mut c: Create, k: KeyEvent) {
        let len = c.types.len();
        match &mut c.name {
            None => match k.code {
                KeyCode::Esc => return,
                KeyCode::Char('j') | KeyCode::Down => c.sel = (c.sel + 1) % len,
                KeyCode::Char('k') | KeyCode::Up => c.sel = (c.sel + len - 1) % len,
                KeyCode::Enter => c.name = Some(c.types[c.sel].clone()),
                _ => {}
            },
            Some(n) => match k.code {
                KeyCode::Esc => return,
                KeyCode::Char(ch) => n.push(ch),
                KeyCode::Backspace => {
                    n.pop();
                }
                KeyCode::Enter => {
                    let r = match &self.config {
                        Some(cfg) => cfg.add_agent(&c.repo, &c.types[c.sel], Some(n.trim())),
                        None => Err(anyhow!("nincs betöltött konfig")),
                    };
                    match r {
                        Ok(id) => {
                            self.reload();
                            self.refresh();
                            self.select_id(&id);
                            self.info(format!("'{id}' létrehozva, Enter: indítás"));
                        }
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                    }
                    return;
                }
                _ => {}
            },
        }
        self.creating = Some(c);
    }
```

- [ ] **Step 3: `app.rs`: `on_key` eleje** (a `confirm_stop` blokk elé)

```rust
        if let Some(c) = self.creating.take() {
            self.on_create_key(c, k);
            return;
        }
        if let Some(id) = self.confirm_delete.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, _| {
                    launch::stop_all(c, a)?;
                    c.remove_agent(&id).map(|_| format!("'{id}' törölve"))
                });
                self.reload();
                self.report(r);
            } else {
                self.info("Törlés megszakítva");
            }
            return;
        }
```

- [ ] **Step 4: `app.rs`: új billentyűk** (a `KeyCode::Char('e')` ág után, a `_ => {}` elé)

```rust
            KeyCode::Char('a') => {
                let (Some(c), Some(Node::Repo(pi, ri) | Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..))) =
                    (&self.config, node)
                else {
                    self.message = Some(("Válassz ki egy repót".into(), true));
                    return;
                };
                let r = &c.projects[pi].repos[ri];
                if r.error.is_some() || c.types.is_empty() {
                    self.message = Some((
                        "A repó hibás, vagy nincs típus az agents.toml-ban".into(),
                        true,
                    ));
                    return;
                }
                self.creating = Some(Create {
                    repo: r.id.clone(),
                    types: c.types.iter().map(|t| t.name.clone()).collect(),
                    sel: 0,
                    name: None,
                });
            }
            KeyCode::Char('d') => match (node, self.selected_instance()) {
                (Some(Node::Agent(..)), Some((a, _))) => {
                    let id = a.id.clone();
                    self.message = Some((format!("Törlöd '{id}'-t (és leállítod)? (y/n)"), true));
                    self.confirm_delete = Some(id);
                }
                _ => self.message = Some(("Válassz ki egy agentet (példány nem törölhető)".into(), true)),
            },
            KeyCode::Char('E') => {
                let settings = self.config.as_ref().map(|c| c.settings.clone()).unwrap_or_default();
                match editor::open_file(&settings, &types_path(&self.config_path)) {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor elindítva (mentés után: R)"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
```
Ha a `Settings`-nek nincs `Default`-ja a `use`-ban, az import a `config::Settings` (van `impl Default`). A `Settings` importja akkor elhagyható, ha a fordító nem kéri.

- [ ] **Step 5: `ui.rs`: popup és súgó**

Importok: `use ratatui::layout::{Constraint, Layout, Rect};`, `use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Wrap};`

A `keys` tömbbe (az `e` után): `("a", "új agent"), ("d", "töröl"), ("E", "típusok"),`

A `draw` végére (a súgósor kirajzolása után):

```rust
    if let Some(c) = &app.creating {
        let area = f.area();
        let w = 44.min(area.width);
        let h = (c.types.len() as u16 + 4).min(area.height);
        let r = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Új agent: {} ", c.repo));
        match &c.name {
            None => {
                let items: Vec<ListItem> =
                    c.types.iter().map(|t| ListItem::new(t.as_str())).collect();
                let list = List::new(items)
                    .block(block)
                    .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
                    .highlight_symbol("› ");
                let mut st = ListState::default().with_selected(Some(c.sel));
                f.render_stateful_widget(list, r, &mut st);
            }
            Some(n) => f.render_widget(
                Paragraph::new(vec![
                    Line::from(format!("Típus: {}", c.types[c.sel])),
                    Line::from(format!("Név: {n}▏")),
                    Line::from("Enter: létrehoz, Esc: mégse".dark_gray()),
                ])
                .block(block),
                r,
            ),
        }
    }
```

- [ ] **Step 6: Build és tesztek**

Run: `cargo build 2>&1 | tail -15 && cargo test 2>&1 | tail -4`
Expected: sikeres build, minden teszt `ok`. Fordítási hiba esetén (a borrow checkerrel a `on_key` `a`/`d` ágai a gyanúsak) a hiba üzenet szerint töltsd le a kölcsönzést (pl. `let id = ...clone()` korábban).

- [ ] **Step 7: Kézi próba tmuxban**

Az előző Task 4 temp konfigjával (`XDG_STATE_HOME` beállítva): `cargo run -- --config $d/projects.toml`. Ellenőrizd: repón `a` → típuslista (j/k, Enter) → név (Enter) → az új agent kijelölve; `Enter` elindítja; `d` + `y` leállítja és törli; `E` megnyitja az `agents.toml`-t; Esc a popupban mégse.

- [ ] **Step 8: Commit**

```bash
git add src/app.rs src/ui.rs
git commit -m "feat: TUI agent létrehozás/törlés, típusfájl szerkesztés" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 7: Példák, README, `.agenthome/` törlése

**Files:**
- Modify: `examples/agents.toml`, `examples/projects.toml`, `README.md`
- Create: `examples/roles/reviewer.md`
- Delete: `.agenthome/`

- [ ] **Step 1: Role fájl áthelyezése, `.agenthome/` törlése**

Először nézd meg a tartalmát (`ls -R .agenthome`; csak `agents.toml` és `roles/reviewer.md` van benne), aztán:

```bash
mkdir -p examples/roles && mv .agenthome/roles/reviewer.md examples/roles/ && rm -rf .agenthome
```

- [ ] **Step 2: `examples/agents.toml` teljes cseréje**

```toml
# Agent-típusok: ~/.config/agenthome/agents.toml (a projects.toml mellett).
# role_file és a skillek útvonala ehhez a fájlhoz képest értendő.
# Az agenteket a TUI-ban (repón `a`) vagy `agenthome add <projekt>/<repo> --type <típus>` hozza létre.

[[type]]
name = "dev"
role = """
Te egy tapasztalt Rust backend fejlesztő vagy. Minden változtatás után futtasd a teszteket.
"""
mcp = ["postgres", "github"]
skills = ["rust-review"]
model = "opus"
permission_mode = "acceptEdits"
extra_args = []
# strict_mcp = false       # true (alap): csak az itt felsorolt MCP-k töltődnek be
# editor = "code"          # típusonként felülírható

[[type]]
name = "reviewer"
role_file = "roles/reviewer.md"
mcp = ["github"]

[mcp.github]
type = "http"
url = "https://api.githubcopilot.com/mcp/"

[mcp.postgres]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-postgres", "postgresql://localhost/shop"]

[skills]
rust-review = "skills/rust-review"
```

- [ ] **Step 3: `examples/projects.toml`**: töröld a `[mcp.github]`, `[mcp.playwright]` és `[skills]` blokkokat és a hozzájuk tartozó "Közös MCP-k" kommentet (átkerültek az `agents.toml`-ba). A fájl tetején a komment: `# Másold ide: ~/.config/agenthome/projects.toml (mellé: agents.toml, lásd examples/agents.toml)`.

- [ ] **Step 4: README**

A "Konfig szerkezete" blokkot cseréld erre:

````
```
~/.config/agenthome/projects.toml     [settings], [[project]]
  └─ <projekt>.toml                   [[repo]] lista (név + útvonal)
~/.config/agenthome/agents.toml       [[type]] agent-típusok, [mcp.*], [skills]
~/.local/state/agenthome/agents.json  a létrehozott agentek (típus + repó + név), a program kezeli
```

Az agentet a TUI-ban hozod létre (repón `a`: típus, majd név), vagy CLI-ből:
`agenthome add shop/backend --type dev [--name x]`, törlés: `d` / `agenthome rm shop/backend/dev`.
A `E` az `agents.toml`-t nyitja az editorban (mentés után `R`).

Relatív útvonalak: a projektfájl a `projects.toml`-hoz, a repók a projektfájlhoz, a `role_file` és
a skillek az `agents.toml`-hoz képest. Az agent azonosítója `projekt/repo/agent`, a tmux session
neve `agenthome-projekt-repo-agent`; a munkamappa a repó útvonala.
Példák: `examples/projects.toml`, `examples/project.toml`, `examples/agents.toml`.
````

A használat blokkba add a két új parancsot (`add`, `rm`), a TUI billentyűk mondatába: `a` új agent, `d` törlés, `E` típusfájl szerkesztése. Töröld a `.agenthome` említéseit (`grep -n agenthome/ README.md`, a `~/.local/state/agenthome/...` útvonalak maradnak).

- [ ] **Step 5: Végső ellenőrzés**

Run: `cargo test 2>&1 | tail -4 && cargo clippy 2>&1 | tail -5 && grep -rn "\.agenthome" src README.md examples | head`
Expected: tesztek `ok`, clippy hibamentes, a `grep` nem talál `.agenthome` mappára utaló sort.

- [ ] **Step 6: Commit**

```bash
git add -A examples README.md .agenthome
git commit -m "docs: új konfig szerkezet, .agenthome törlése" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

## Self-review (spec lefedettség)

- Konfig (`agents.toml` típusok, mcp/skills átköltözés, `workdir` megszűnik, repó-szintű betöltés törlése): Task 2, 7.
- `agents.json` és ismeretlen típus hibaként: Task 1, 2 (`loads_tree` agents[2]).
- TUI `a`/`d`/`E` + popup: Task 5, 6. CLI `add`/`rm`: Task 4.
- Futó agent törlése előbb leállítja: `launch::stop_all` (Task 4), TUI `d` (Task 6).
- Tesztek: store roundtrip, típus parse + unknown field, add/remove, dry-run kézi (Task 4).
- Típusnevek: `Entry.kind`, `Config::{add_agent, remove_agent, types, load_with}`, `types_path`, `launch::stop_all`, `editor::open_file`, `app::Create` következetesen használva.
