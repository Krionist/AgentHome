//! Per-task git worktrees: `<repo>/../<repo>-wt/task-<id>` on branch `task-<id>`, created from the
//! repo's main branch. Outside the repo, so nothing needs to be git-ignored.

use crate::tasks::Worktree;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn branch(id: u32) -> String {
    format!("task-{id}")
}

/// `<repo>/../<repo name>-wt/task-<id>`.
pub fn path_for(repo: &Path, id: u32) -> PathBuf {
    let name = repo.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    repo.parent()
        .unwrap_or(Path::new("."))
        .join(format!("{name}-wt"))
        .join(branch(id))
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .context("cannot run git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Working-tree summary of a git repo, shown on the project/repo rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GitStat {
    /// Uncommitted changes (changed, staged or untracked paths).
    pub dirty: u32,
    /// Commits to push (ahead of upstream).
    pub ahead: u32,
    /// Commits to pull (behind upstream, as of the last fetch).
    pub behind: u32,
}

/// `git status` of `dir`; `None` when it is not a git repo (or git fails).
// ponytail: never fetches, so `behind` is only as fresh as the last fetch/pull.
pub fn git_stat(dir: &Path) -> Option<GitStat> {
    git(dir, &["status", "--porcelain=v2", "--branch"])
        .ok()
        .map(|s| parse_status(&s))
}

fn parse_status(text: &str) -> GitStat {
    let mut st = GitStat::default();
    for line in text.lines() {
        if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut it = ab.split(' ');
            let num = |s: Option<&str>| s.and_then(|s| s[1..].parse().ok()).unwrap_or(0);
            st.ahead = num(it.next());
            st.behind = num(it.next());
        } else if !line.starts_with('#') && !line.is_empty() {
            st.dirty += 1;
        }
    }
    st
}

/// The repo's main branch: `main`, else `master`.
fn main_branch(repo: &Path) -> Result<String> {
    ["main", "master"]
        .into_iter()
        .find(|b| {
            git(
                repo,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{b}"),
                ],
            )
            .is_ok()
        })
        .map(str::to_string)
        .context("the repo has no main (or master) branch")
}

/// Creates the worktree and branch of task `id` (reuses an existing worktree directory).
pub fn create(repo: &Path, id: u32) -> Result<Worktree> {
    if !repo.join(".git").exists() {
        bail!(
            "{} is not a git repository: no worktree possible",
            repo.display()
        );
    }
    let base = main_branch(repo)?;
    let path = path_for(repo, id);
    if !path.is_dir() {
        let p = path.display().to_string();
        git(repo, &["worktree", "add", "-b", &branch(id), &p, &base])?;
    }
    Ok(Worktree {
        path,
        repo: repo.to_path_buf(),
        base,
    })
}

/// The diff command: the configured one (or `git diff`) with `{base}` / `{branch}` replaced; a
/// command without a placeholder gets `base...branch` appended. Run in the repo directory.
// ponytail: whitespace split, no quoting: wrap anything fancy in a script.
pub fn diff_argv(configured: Option<&str>, base: &str, branch: &str) -> Vec<String> {
    let range = format!("{base}...{branch}");
    let Some(c) = configured.map(str::trim).filter(|c| !c.is_empty()) else {
        // `less -R` without `-F`: the session must not vanish for a short diff.
        return [
            "git",
            "-c",
            "core.pager=less -R",
            "diff",
            "--color=always",
            &range,
        ]
        .map(String::from)
        .to_vec();
    };
    let placeholders = c.contains("{base}") || c.contains("{branch}");
    let mut v: Vec<String> = c
        .split_whitespace()
        .map(|w| w.replace("{base}", base).replace("{branch}", branch))
        .collect();
    if !placeholders {
        v.push(range);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_branches() {
        assert_eq!(branch(9), "task-9");
        assert_eq!(
            path_for(Path::new("/code/app"), 9),
            Path::new("/code/app-wt/task-9")
        );
    }

    #[test]
    fn diff_command_lines() {
        let a = |c| diff_argv(c, "main", "task-3").join(" ");
        assert_eq!(
            a(None),
            "git -c core.pager=less -R diff --color=always main...task-3"
        );
        assert_eq!(a(Some("  ")), a(None));
        assert_eq!(a(Some("delta")), "delta main...task-3");
        assert_eq!(a(Some("git difftool -d")), "git difftool -d main...task-3");
        assert_eq!(
            a(Some("git difftool {base} {branch}")),
            "git difftool main task-3"
        );
    }

    #[test]
    fn create_needs_a_git_repo() {
        let dir = std::env::temp_dir().join(format!("agenthome-wt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = create(&dir, 1).unwrap_err().to_string();
        assert!(e.contains("not a git repository"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn status_counts() {
        let out = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -3\n1 .M N... a\n? new.txt\n";
        assert_eq!(
            parse_status(out),
            GitStat {
                dirty: 2,
                ahead: 2,
                behind: 3
            }
        );
        assert_eq!(parse_status("# branch.head main\n"), GitStat::default());
    }
}
