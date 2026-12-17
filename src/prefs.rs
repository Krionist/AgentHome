//! User preferences set from the TUI/CLI: `~/.local/state/agenthome/prefs.json`.
//! Never touches the user's own `projects.toml`.

use crate::config::{Config, state_dir};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How agents, the editor and the Markdown viewer are shown when the TUI runs inside tmux.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenMode {
    /// Floating tmux popup over the TUI (closed with `<prefix> d`).
    #[default]
    Popup,
    /// A tmux window of the TUI's own session.
    Window,
    /// A pane below the TUI.
    Pane,
    /// A pane right of the TUI (side by side).
    Side,
}

impl OpenMode {
    /// The next mode in the settings cycle: popup, window, pane, side, popup.
    pub fn next(self) -> Self {
        match self {
            Self::Popup => Self::Window,
            Self::Window => Self::Pane,
            Self::Pane => Self::Side,
            Self::Side => Self::Popup,
        }
    }

    /// A split next to the TUI (pane or side), managed by the app.
    pub fn is_split(self) -> bool {
        matches!(self, Self::Pane | Self::Side)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Popup => "popup",
            Self::Window => "window",
            Self::Pane => "pane",
            Self::Side => "side",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Popup => "floating window, close with <prefix> d",
            Self::Window => "own tmux window",
            Self::Pane => "bottom split",
            Self::Side => "right split",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prefs {
    /// Overrides the default `projects.toml` location (a `--config` flag still wins).
    pub config_path: Option<PathBuf>,
    /// Start agents through `headroom wrap claude --`.
    pub headroom: bool,
    /// Overrides `[settings] editor` of `projects.toml`.
    pub editor: Option<String>,
    /// Markdown viewer command for task results; unset: the first of glow, mdcat, bat, less on `PATH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
    /// Diff command for worktree tasks (`{base}` / `{branch}` placeholders; without them
    /// `base...branch` is appended); unset: `git diff` in a pager.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// How sessions are opened inside tmux; unset = popup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_mode: Option<OpenMode>,
    /// `G` on a repo opens lazygit there; off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lazygit: bool,
    /// Stop agents idle for `idle_minutes` (resumed on the next tag or task); off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub idle_stop: bool,
    /// Minutes before an idle agent is stopped; unset = `DEFAULT_IDLE_MINUTES`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
    /// Above `mem_percent` system RAM use, stop the longest-waiting agent; off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mem_stop: bool,
    /// RAM threshold in percent; unset = `DEFAULT_MEM_PERCENT`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_percent: Option<u8>,
    /// At or above `mem_percent` system RAM use, MCP calls (create_agent, agent tags) start no agent; off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mem_block: bool,
}

pub const DEFAULT_IDLE_MINUTES: u32 = 30;
pub const DEFAULT_MEM_PERCENT: u8 = 85;

impl Prefs {
    pub fn idle_minutes(&self) -> u32 {
        self.idle_minutes.unwrap_or(DEFAULT_IDLE_MINUTES)
    }

    pub fn mem_percent(&self) -> u8 {
        self.mem_percent.unwrap_or(DEFAULT_MEM_PERCENT)
    }

    /// Error when `mem_block` is on and RAM use (`used`, percent) is at or above the threshold.
    pub fn check_mem_start(&self, used: Option<u8>) -> Result<()> {
        if self.mem_block
            && let Some(u) = used
            && u >= self.mem_percent()
        {
            anyhow::bail!(
                "RAM use is {u}% (limit {}%): AgentHome starts no new agent now; try again later",
                self.mem_percent()
            );
        }
        Ok(())
    }
}

/// RAM guard for agent starts requested over MCP (see `Prefs::check_mem_start`).
pub fn mem_start_guard() -> Result<()> {
    load()
        .unwrap_or_default()
        .check_mem_start(crate::tmux::ram_used_percent())
}

pub const HEADROOM_MISSING: &str = "headroom not found, starting plain claude";

pub fn path() -> PathBuf {
    state_dir().join("prefs.json")
}

/// Missing file = defaults; invalid JSON = error.
pub fn load() -> Result<Prefs> {
    load_from(&path())
}

pub fn load_from(path: &Path) -> Result<Prefs> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("invalid: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Prefs::default()),
        Err(e) => Err(e).with_context(|| format!("unreadable: {}", path.display())),
    }
}

impl Prefs {
    pub fn save(&self) -> Result<()> {
        self.save_to(&path())
    }

    /// Writes to a temp file, then renames, so a crash cannot truncate prefs.json.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .and_then(|_| std::fs::rename(&tmp, path))
            .with_context(|| format!("not writable: {}", path.display()))
    }

    /// Sets the config's headroom flag. Returns a warning if headroom is wanted but missing.
    pub fn apply(&self, cfg: &mut Config) -> Option<&'static str> {
        cfg.headroom = self.headroom && headroom_installed();
        if let Some(e) = &self.editor {
            cfg.settings.editor = e.clone();
        }
        (self.headroom && !cfg.headroom).then_some(HEADROOM_MISSING)
    }
}

/// True if an executable `headroom` is on `PATH`.
pub fn headroom_installed() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    in_dirs("headroom", std::env::split_paths(&path))
}

pub fn lazygit_installed() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    in_dirs("lazygit", std::env::split_paths(&path))
}

fn in_dirs(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> bool {
    dirs.into_iter().any(|d| is_exec(&d.join(name)))
}

fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// True if the first word of `cmd` is an executable file (when it contains `/`) or is found in `dirs`.
pub fn command_exists(cmd: &str, dirs: impl IntoIterator<Item = PathBuf>) -> bool {
    match cmd.split_whitespace().next() {
        None => false,
        Some(prog) if prog.contains('/') => is_exec(Path::new(prog)),
        Some(prog) => in_dirs(prog, dirs),
    }
}

/// Checks an editor command typed in the settings: non-blank, runnable (uses `PATH`).
pub fn validate_editor(input: &str) -> Result<(), String> {
    validate_command(input, "editor")
}

/// Same for the Markdown viewer command.
pub fn validate_viewer(input: &str) -> Result<(), String> {
    validate_command(input, "viewer")
}

/// Same for the diff command.
pub fn validate_diff(input: &str) -> Result<(), String> {
    validate_command(input, "diff command")
}

fn validate_command(input: &str, what: &str) -> Result<(), String> {
    if input.is_empty() {
        return Ok(());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    if command_exists(input, std::env::split_paths(&path)) {
        Ok(())
    } else {
        Err(format!(
            "{what} not found: {}",
            input.split_whitespace().next().unwrap_or("")
        ))
    }
}

/// Viewers tried, in this order, when none is configured.
pub const AUTO_VIEWERS: [&str; 4] = ["glow", "mdcat", "bat", "less"];

/// The viewer command: the configured one (if not blank), else the first of `AUTO_VIEWERS` found in `dirs`.
pub fn pick_viewer(
    configured: Option<&str>,
    dirs: impl IntoIterator<Item = PathBuf>,
) -> Option<String> {
    if let Some(c) = configured.map(str::trim).filter(|c| !c.is_empty()) {
        return Some(c.to_string());
    }
    let dirs: Vec<PathBuf> = dirs.into_iter().collect();
    AUTO_VIEWERS
        .into_iter()
        .find(|v| in_dirs(v, dirs.iter().cloned()))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn mem_start_guard_blocks_at_threshold() {
        let mut p = Prefs::default();
        assert!(p.check_mem_start(Some(99)).is_ok(), "off by default");
        p.mem_block = true;
        assert!(p.check_mem_start(Some(84)).is_ok());
        assert!(p.check_mem_start(Some(85)).is_err());
        assert!(
            p.check_mem_start(None).is_ok(),
            "unknown RAM use never blocks"
        );
        p.mem_percent = Some(90);
        assert!(p.check_mem_start(Some(89)).is_ok());
    }

    #[test]
    fn roundtrip_missing_and_invalid() {
        let dir = std::env::temp_dir().join(format!("agenthome-prefs-{}", std::process::id()));
        let f = dir.join("sub/prefs.json");
        assert_eq!(
            load_from(&f).unwrap(),
            Prefs::default(),
            "missing = default"
        );
        let p = Prefs {
            config_path: Some("/x/projects.toml".into()),
            headroom: true,
            editor: Some("hx -w".into()),
            viewer: Some("glow -p".into()),
            diff: Some("delta".into()),
            open_mode: Some(OpenMode::Window),
            lazygit: true,
            idle_stop: true,
            idle_minutes: Some(45),
            mem_stop: true,
            mem_percent: Some(90),
            mem_block: true,
        };
        p.save_to(&f).unwrap();
        assert_eq!(load_from(&f).unwrap(), p);
        std::fs::write(&f, "{}").unwrap();
        assert_eq!(
            load_from(&f).unwrap(),
            Prefs::default(),
            "empty object = default"
        );
        std::fs::write(&f, r#"{"headroom":true,"config_path":"/a"}"#).unwrap();
        let old = load_from(&f).unwrap();
        assert!(
            old.headroom && old.editor.is_none(),
            "old file without editor"
        );
        assert!(old.viewer.is_none(), "old file without viewer");
        assert!(old.open_mode.is_none(), "old file without open_mode");
        let json = serde_json::to_string(&Prefs::default()).unwrap();
        assert!(!json.contains("viewer"), "None is not written: {json}");
        assert!(!json.contains("open_mode"), "None is not written: {json}");
        std::fs::write(&f, "not json").unwrap();
        assert!(load_from(&f).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_mode_serde_and_cycle() {
        let get = |j: &str| serde_json::from_str::<Prefs>(j).map(|p| p.open_mode);
        assert_eq!(
            get(r#"{"open_mode":"popup"}"#).unwrap(),
            Some(OpenMode::Popup)
        );
        assert_eq!(
            get(r#"{"open_mode":"window"}"#).unwrap(),
            Some(OpenMode::Window)
        );
        assert_eq!(
            get(r#"{"open_mode":"pane"}"#).unwrap(),
            Some(OpenMode::Pane)
        );
        assert_eq!(get("{}").unwrap(), None, "missing = None");
        assert!(get(r#"{"open_mode":"Popup"}"#).is_err(), "lowercase only");
        assert_eq!(OpenMode::default(), OpenMode::Popup);
        let json = serde_json::to_string(&Prefs {
            open_mode: Some(OpenMode::Pane),
            ..Prefs::default()
        })
        .unwrap();
        assert!(json.contains(r#""open_mode":"pane""#), "{json}");
        let m = OpenMode::Popup;
        assert_eq!(m.next(), OpenMode::Window);
        assert_eq!(m.next().next(), OpenMode::Pane);
        assert_eq!(m.next().next().next(), OpenMode::Side);
        assert_eq!(m.next().next().next().next(), m);
        assert_eq!(
            get(r#"{"open_mode":"side"}"#).unwrap(),
            Some(OpenMode::Side)
        );
    }

    #[test]
    fn finds_headroom_in_given_dirs() {
        let dir = std::env::temp_dir().join(format!("agenthome-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!in_dirs("headroom", [dir.clone()]));
        let bin = dir.join("headroom");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        assert!(!in_dirs("headroom", [dir.clone()]), "not executable");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(in_dirs(
            "headroom",
            [PathBuf::from("/nonexistent"), dir.clone()]
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn viewer_choice_auto_order_and_configured_wins() {
        let dir = std::env::temp_dir().join(format!("agenthome-view-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = || [dir.clone()];
        let add = |name: &str| {
            let bin = dir.join(name);
            std::fs::write(&bin, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        assert_eq!(pick_viewer(None, d()), None, "nothing installed");
        // Not an automatic viewer: ignored.
        add("typora");
        assert_eq!(pick_viewer(Some("  "), d()), None);
        for (name, want) in [
            ("less", "less"),
            ("bat", "bat"),
            ("mdcat", "mdcat"),
            ("glow", "glow"),
        ] {
            add(name);
            assert_eq!(pick_viewer(None, d()).as_deref(), Some(want));
        }
        // A configured command wins (even over an installed glow), blank counts as unset.
        assert_eq!(
            pick_viewer(Some(" typora --x "), d()).as_deref(),
            Some("typora --x")
        );
        assert_eq!(pick_viewer(Some(""), d()).as_deref(), Some("glow"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn command_exists_checks_first_word() {
        let dir = std::env::temp_dir().join(format!("agenthome-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("myed");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let d = || [dir.clone()];
        assert!(command_exists("myed -w --flag", d()));
        assert!(!command_exists("other", d()));
        assert!(!command_exists("   ", d()));
        assert!(command_exists(&format!("{} x", bin.display()), []));
        assert!(!command_exists("/nonexistent/ed", []));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
