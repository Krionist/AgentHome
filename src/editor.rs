//! Opens an editor in the agent's working directory, or on `agents.toml`.

use crate::config::{Agent, Config, EditorMode, Project, Repo, Settings};
use crate::tasks::Worktree;
use crate::tmux;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const GUI_EDITORS: &[&str] = &[
    "code",
    "codium",
    "cursor",
    "zed",
    "subl",
    "idea",
    "gedit",
    "kate",
    "windsurf",
    // Markdown viewers
    "typora",
    "marktext",
    "xdg-open",
    "open",
    "apostrophe",
    "ghostwriter",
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

/// Opens lazygit in a repo's directory (own `<prefix>-<project>-<repo>-git` tmux session, ends with lazygit).
/// `id`: `project/repo` or `project` (the project agents' working directory).
pub fn open_lazygit(cfg: &Config, dir: &Path, id: &str) -> Result<String> {
    if !crate::prefs::lazygit_installed() {
        bail!("lazygit is not installed");
    }
    if !dir.is_dir() {
        bail!("the directory does not exist: {}", dir.display());
    }
    let session = format!("{}-{}-git", cfg.settings.tmux_prefix, id.replace('/', "-"));
    if !tmux::has_session(&session) {
        tmux::new_session(&session, dir, &["lazygit".to_string()])?;
    }
    Ok(session)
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

/// Opens a single config file in its own `<prefix>-edit-<label>` session; `Settings` is passed
/// separately so it works with a broken config too.
pub fn open_file(settings: &Settings, file: &Path, label: &str) -> Result<Option<String>> {
    let mut cmd = editor_cmd(&settings.editor)?;
    cmd.push(file.display().to_string());
    let dir = file.parent().unwrap_or(Path::new("."));
    if is_gui(&cmd[0], settings.editor_gui) {
        spawn_gui(&cmd, dir)?;
        return Ok(None);
    }
    let session = format!("{}-edit-{}", settings.tmux_prefix, label.replace('/', "-"));
    if !tmux::has_session(&session) {
        tmux::new_session(&session, dir, &cmd)?;
    }
    Ok(Some(session))
}

// ponytail: a bare known viewer name gets the switches that make it page and wait for `q`; any
// other (configured) command is simply run with the file appended.
const VIEWER_ARGS: &[(&str, &[&str])] = &[
    ("glow", &["-p"]),
    ("mdcat", &["-p"]),
    ("bat", &["--paging=always", "-l", "md"]),
    ("less", &[]),
];

pub const NO_VIEWER: &str = "No Markdown viewer found: set one in the settings (S)";

/// The viewer's argument list for `file`: the viewer (configured, else found in `dirs`) with its
/// pager switches (a bare known name) or the command's own words, then the file.
pub fn viewer_argv(
    configured: Option<&str>,
    dirs: impl IntoIterator<Item = PathBuf>,
    file: &Path,
) -> Result<Vec<String>> {
    let viewer = crate::prefs::pick_viewer(configured, dirs).context(NO_VIEWER)?;
    let mut cmd = editor_cmd(&viewer)?;
    if let [prog] = cmd.as_slice() {
        let name = Path::new(prog).file_name().and_then(|s| s.to_str());
        if let Some((_, extra)) = VIEWER_ARGS.iter().find(|(n, _)| Some(*n) == name) {
            cmd.extend(extra.iter().map(|s| s.to_string()));
        }
    }
    cmd.push(file.display().to_string());
    Ok(cmd)
}

/// How a result viewer was opened.
#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    /// A terminal viewer in this tmux session (it ends with the viewer).
    Session(String),
    /// A GUI viewer (its program name), started on its own.
    Gui(String),
}

/// Opens a task result in the Markdown viewer (`<prefix>-view-<id>` tmux session for terminal viewers).
pub fn open_viewer(prefix: &str, configured: Option<&str>, file: &Path, id: u32) -> Result<Opened> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let cmd = viewer_argv(configured, std::env::split_paths(&path), file)?;
    let dir = file.parent().unwrap_or(Path::new("."));
    if is_gui(&cmd[0], None) {
        spawn_gui(&cmd, dir)?;
        return Ok(Opened::Gui(cmd[0].clone()));
    }
    let session = format!("{prefix}-view-{id}");
    if !tmux::has_session(&session) {
        tmux::new_session(&session, dir, &cmd)?;
    }
    Ok(Opened::Session(session))
}

/// Shows a task's diff (`<prefix>-diff-<id>` tmux session for terminal commands, run in the repo).
pub fn open_diff(prefix: &str, configured: Option<&str>, wt: &Worktree, id: u32) -> Result<Opened> {
    let cmd = crate::worktree::diff_argv(configured, &wt.base, &crate::worktree::branch(id));
    if is_gui(&cmd[0], None) {
        spawn_gui(&cmd, &wt.repo)?;
        return Ok(Opened::Gui(cmd[0].clone()));
    }
    let session = format!("{prefix}-diff-{id}");
    // A finished diff may linger (a pager still open): always show the current one.
    if tmux::has_session(&session) {
        tmux::kill_session(&session)?;
    }
    tmux::new_session(&session, &wt.repo, &cmd)?;
    Ok(Opened::Session(session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn gui_viewers_are_recognised() {
        for v in [
            "typora",
            "marktext",
            "xdg-open",
            "open",
            "apostrophe",
            "ghostwriter",
        ] {
            assert!(is_gui(v, None), "{v}");
        }
        assert!(is_gui("/usr/bin/typora", None));
        assert!(!is_gui("glow", None) && !is_gui("less", None));
    }

    #[test]
    fn viewer_command_lines() {
        let dir = std::env::temp_dir().join(format!("agenthome-viewer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = || [dir.clone()];
        let f = Path::new("/s/tasks/7.md");
        let argv = |c: Option<&str>| viewer_argv(c, d(), f).map(|v| v.join(" "));
        let e = argv(None).unwrap_err().to_string();
        assert_eq!(e, NO_VIEWER, "no viewer at all");
        let add = |name: &str| {
            let bin = dir.join(name);
            std::fs::write(&bin, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for n in ["less", "bat", "mdcat", "glow"] {
            add(n);
        }
        assert_eq!(argv(None).unwrap(), "glow -p /s/tasks/7.md");
        assert_eq!(argv(Some("glow")).unwrap(), "glow -p /s/tasks/7.md");
        assert_eq!(argv(Some("mdcat")).unwrap(), "mdcat -p /s/tasks/7.md");
        assert_eq!(
            argv(Some("bat")).unwrap(),
            "bat --paging=always -l md /s/tasks/7.md"
        );
        assert_eq!(argv(Some("less")).unwrap(), "less /s/tasks/7.md");
        // A configured command with arguments: its words + the file, no extra switches.
        assert_eq!(
            argv(Some("glow -w 100")).unwrap(),
            "glow -w 100 /s/tasks/7.md"
        );
        assert_eq!(argv(Some("typora")).unwrap(), "typora /s/tasks/7.md");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
