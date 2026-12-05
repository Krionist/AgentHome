//! Opens an editor in the agent's working directory, or on `agents.toml`.

use crate::config::{Agent, Config, EditorMode, Project, Repo, Settings};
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
        bail!("the editor command is empty");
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
        .with_context(|| format!("cannot start: {}", cmd[0]))?;
    Ok(())
}

/// Opens the editor. If it opened inside tmux, returns the session to switch to.
pub fn open(cfg: &Config, agent: &Agent) -> Result<Option<String>> {
    let editor = agent.editor.as_deref().unwrap_or(&cfg.settings.editor);
    let mut cmd = editor_cmd(editor)?;
    cmd.push(".".into());
    let workdir = &agent.dir;
    if !workdir.is_dir() {
        bail!("working directory does not exist: {}", workdir.display());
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

    // Agent is not running: use a separate editor session (switch to it if it already exists).
    let edit_session = format!("{session}-edit");
    if !tmux::has_session(&edit_session) {
        tmux::new_session(&edit_session, workdir, &cmd)?;
    }
    Ok(Some(edit_session))
}

/// Opens the editor in a repo's directory (no agent needed): uses the global editor settings.
/// Outside GUI mode it runs in its own `<prefix>-<project>-<repo>-edit` tmux session.
pub fn open_repo(cfg: &Config, repo: &Repo) -> Result<Option<String>> {
    open_dir(cfg, &repo.path, &repo.id)
}

/// Same for a project's working directory (`<prefix>-<project>-edit` session).
pub fn open_project(cfg: &Config, project: &Project) -> Result<Option<String>> {
    open_dir(cfg, &project.dir, &project.name)
}

fn open_dir(cfg: &Config, dir: &Path, id: &str) -> Result<Option<String>> {
    let mut cmd = editor_cmd(&cfg.settings.editor)?;
    cmd.push(".".into());
    if !dir.is_dir() {
        bail!("the directory does not exist: {}", dir.display());
    }
    if is_gui(&cmd[0], cfg.settings.editor_gui) {
        spawn_gui(&cmd, dir)?;
        return Ok(None);
    }
    let session = format!("{}-{}-edit", cfg.settings.tmux_prefix, id.replace('/', "-"));
    if !tmux::has_session(&session) {
        tmux::new_session(&session, dir, &cmd)?;
    }
    Ok(Some(session))
}

/// Opens a single file (`agents.toml`); `Settings` is passed separately so it works with a broken config too.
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
