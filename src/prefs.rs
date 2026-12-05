//! User preferences set from the TUI/CLI: `~/.local/state/agenthome/prefs.json`.
//! Never touches the user's own `projects.toml`.

use crate::config::{Config, state_dir};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prefs {
    /// Overrides the default `projects.toml` location (a `--config` flag still wins).
    pub config_path: Option<PathBuf>,
    /// Start agents through `headroom wrap claude --`.
    pub headroom: bool,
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
        (self.headroom && !cfg.headroom).then_some(HEADROOM_MISSING)
    }
}

/// True if an executable `headroom` is on `PATH`.
pub fn headroom_installed() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    in_dirs(std::env::split_paths(&path))
}

fn in_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    dirs.into_iter().any(|d| {
        std::fs::metadata(d.join("headroom"))
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
        };
        p.save_to(&f).unwrap();
        assert_eq!(load_from(&f).unwrap(), p);
        std::fs::write(&f, "{}").unwrap();
        assert_eq!(
            load_from(&f).unwrap(),
            Prefs::default(),
            "empty object = default"
        );
        std::fs::write(&f, "not json").unwrap();
        assert!(load_from(&f).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_headroom_in_given_dirs() {
        let dir = std::env::temp_dir().join(format!("agenthome-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!in_dirs([dir.clone()]));
        let bin = dir.join("headroom");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        assert!(!in_dirs([dir.clone()]), "not executable");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(in_dirs([PathBuf::from("/nonexistent"), dir.clone()]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
