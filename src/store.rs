//! Agents created by the TUI/CLI: `~/.local/state/agenthome/agents.json`.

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
    /// Missing: a project-level agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// First prompt passed at launch (like `claude "prompt"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// Missing file = empty list.
pub fn load(path: &Path) -> Result<Vec<Entry>> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("invalid: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("unreadable: {}", path.display())),
    }
}

/// Writes to a temp file, then renames, so a crash cannot truncate agents.json.
pub fn save(path: &Path, entries: &[Entry]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(entries)?)
        .and_then(|_| std::fs::rename(&tmp, path))
        .with_context(|| format!("not writable: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_missing() {
        let dir = std::env::temp_dir().join(format!("agenthome-store-{}", std::process::id()));
        let f = dir.join("sub/agents.json");
        assert!(load(&f).unwrap().is_empty(), "missing file = empty");
        let e = Entry {
            name: "dev".into(),
            kind: "dev".into(),
            project: "shop".into(),
            repo: Some("be".into()),
            prompt: Some("asd".into()),
        };
        let p = Entry {
            repo: None,
            ..e.clone()
        };
        save(&f, &[e.clone(), p.clone()]).unwrap();
        assert_eq!(load(&f).unwrap(), vec![e, p]);
        assert_eq!(
            std::fs::read_to_string(&f)
                .unwrap()
                .matches("\"repo\"")
                .count(),
            1,
            "project-level entry has no repo field"
        );
        assert!(std::fs::read_to_string(&f).unwrap().contains("\"type\""));
        std::fs::write(&f, "not json").unwrap();
        assert!(load(&f).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
