//! Editor megnyitása az agent munkamappájában.

use crate::config::{Agent, Config, EditorMode};
use crate::tmux;
use anyhow::{Context, Result, bail};
use std::process::{Command, Stdio};

const GUI_EDITORS: &[&str] = &[
    "code", "codium", "cursor", "zed", "subl", "idea", "gedit", "kate", "windsurf",
];

/// Megnyitja az editort. Ha tmuxban nyílt meg, visszaadja a sessiont, amire át kell váltani.
pub fn open(cfg: &Config, agent: &Agent) -> Result<Option<String>> {
    let editor = agent.editor.as_deref().unwrap_or(&cfg.settings.editor);
    let mut cmd: Vec<String> = editor.split_whitespace().map(str::to_string).collect();
    if cmd.is_empty() {
        bail!("az editor parancs üres");
    }
    cmd.push(".".into());
    let workdir = agent.workdir_path();
    if !workdir.is_dir() {
        bail!("a munkamappa nem létezik: {}", agent.workdir);
    }

    let gui = agent
        .editor_gui
        .or(cfg.settings.editor_gui)
        .unwrap_or_else(|| {
            let prog = std::path::Path::new(&cmd[0])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            GUI_EDITORS.contains(&prog)
        });
    if gui {
        Command::new(&cmd[0])
            .args(&cmd[1..])
            .current_dir(&workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("nem indítható: {}", cmd[0]))?;
        return Ok(None);
    }

    let session = cfg.session_name(agent);
    if tmux::has_session(&session) {
        match cfg.settings.editor_mode {
            EditorMode::Window => tmux::new_window(&session, &workdir, "editor", &cmd)?,
            EditorMode::Split => tmux::split_window(&session, &workdir, &cmd)?,
        }
        return Ok(Some(session));
    }

    // Az agent nem fut: külön editor session (ha már van, csak oda váltunk).
    let edit_session = format!("{session}-edit");
    if !tmux::has_session(&edit_session) {
        tmux::new_session(&edit_session, &workdir, &cmd)?;
    }
    Ok(Some(edit_session))
}
