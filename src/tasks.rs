//! Tasks: `~/.local/state/agenthome/tasks.json`. A task belongs to a project and may have
//! subtasks (two levels at most). All logic works on a plain `Vec<Task>`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Closing sentence of the task prompt (phase 2 will point it at the MCP `complete_task` tool).
pub const REPORT_LINE: &str =
    "When you have finished, report the result clearly and mention task #";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Todo,
    Doing,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: u32,
    pub project: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: Status,
    /// Agent id (`project/repo/agent` or `project/agent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// Parent task id; missing: a top-level task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
}

pub fn default_path() -> PathBuf {
    crate::config::state_dir().join("tasks.json")
}

/// Missing file = empty list.
pub fn load(path: &Path) -> Result<Vec<Task>> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("invalid: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("unreadable: {}", path.display())),
    }
}

/// Writes to a temp file, then renames, so a crash cannot truncate tasks.json.
pub fn save(path: &Path, tasks: &[Task]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(tasks)?)
        .and_then(|_| std::fs::rename(&tmp, path))
        .with_context(|| format!("not writable: {}", path.display()))
}

pub fn get(tasks: &[Task], id: u32) -> Option<&Task> {
    tasks.iter().find(|t| t.id == id)
}

fn get_mut(tasks: &mut [Task], id: u32) -> Result<&mut Task> {
    tasks
        .iter_mut()
        .find(|t| t.id == id)
        .with_context(|| format!("no such task: #{id}"))
}

/// Adds a task and returns its id (max id + 1). `parent` must be an existing top-level task
/// of the same project.
pub fn add(
    tasks: &mut Vec<Task>,
    project: &str,
    title: &str,
    description: &str,
    parent: Option<u32>,
) -> Result<u32> {
    let title = title.trim();
    if title.is_empty() {
        bail!("the task title must not be empty");
    }
    if let Some(pid) = parent {
        let Some(p) = get(tasks, pid) else {
            bail!("no such parent task: #{pid}");
        };
        if p.project != project {
            bail!("parent task #{pid} belongs to another project");
        }
        if p.parent.is_some() {
            bail!("task #{pid} is a subtask: subtasks cannot have subtasks");
        }
    }
    let id = tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    tasks.push(Task {
        id,
        project: project.into(),
        title: title.into(),
        description: description.trim().into(),
        status: Status::Todo,
        assignee: None,
        parent,
    });
    Ok(id)
}

/// Deletes the task and its subtasks.
pub fn delete(tasks: &mut Vec<Task>, id: u32) -> Result<()> {
    if get(tasks, id).is_none() {
        bail!("no such task: #{id}");
    }
    tasks.retain(|t| t.id != id && t.parent != Some(id));
    Ok(())
}

/// Edits title and description (title must not be empty).
pub fn edit(tasks: &mut [Task], id: u32, title: &str, description: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() {
        bail!("the task title must not be empty");
    }
    let t = get_mut(tasks, id)?;
    t.title = title.into();
    t.description = description.trim().into();
    Ok(())
}

// Used by the MCP tools in phase 2.
#[allow(dead_code)]
pub fn set_status(tasks: &mut [Task], id: u32, status: Status) -> Result<()> {
    get_mut(tasks, id)?.status = status;
    Ok(())
}

/// The project's top-level tasks, in id order.
pub fn top_level<'a>(tasks: &'a [Task], project: &str) -> Vec<&'a Task> {
    tasks
        .iter()
        .filter(|t| t.project == project && t.parent.is_none())
        .collect()
}

pub fn children(tasks: &[Task], id: u32) -> Vec<&Task> {
    tasks.iter().filter(|t| t.parent == Some(id)).collect()
}

/// Assigns a leaf task to an agent; a todo task becomes doing.
pub fn assign(tasks: &mut [Task], id: u32, agent: &str) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("task #{id} has subtasks: assign a subtask");
    }
    let t = get_mut(tasks, id)?;
    t.assignee = Some(agent.into());
    if t.status == Status::Todo {
        t.status = Status::Doing;
    }
    Ok(())
}

/// (done, total) of a parent task with subtasks.
pub fn progress(tasks: &[Task], id: u32) -> Option<(usize, usize)> {
    let c = children(tasks, id);
    (!c.is_empty()).then(|| {
        (
            c.iter().filter(|t| t.status == Status::Done).count(),
            c.len(),
        )
    })
}

/// A parent task's status follows its subtasks; a leaf's is its own.
pub fn effective_status(tasks: &[Task], t: &Task) -> Status {
    let c = children(tasks, t.id);
    if c.is_empty() {
        return t.status;
    }
    let done = c.iter().filter(|s| s.status == Status::Done).count();
    if done == c.len() {
        Status::Done
    } else if done > 0 || c.iter().any(|s| s.status == Status::Doing) {
        Status::Doing
    } else {
        Status::Todo
    }
}

/// Leaf: done <-> todo. A parent's status follows its subtasks.
pub fn toggle_done(tasks: &mut [Task], id: u32) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("status follows its subtasks");
    }
    let t = get_mut(tasks, id)?;
    t.status = if t.status == Status::Done {
        Status::Todo
    } else {
        Status::Done
    };
    Ok(())
}

/// The first prompt an agent gets for the task.
pub fn prompt_for(tasks: &[Task], t: &Task) -> String {
    let mut s = format!("Task #{}: {}\n", t.id, t.title);
    if !t.description.is_empty() {
        s.push_str(&format!("\n{}\n", t.description));
    }
    if let Some(p) = t.parent.and_then(|pid| get(tasks, pid)) {
        s.push_str(&format!("\n(Part of #{}: {})\n", p.id, p.title));
    }
    s.push_str(&format!("\n{REPORT_LINE}{}.", t.id));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Task> {
        let mut v = Vec::new();
        add(&mut v, "shop", "Parent", "", None).unwrap(); // 1
        add(&mut v, "shop", "Sub A", "", Some(1)).unwrap(); // 2
        add(&mut v, "shop", "Sub B", "", Some(1)).unwrap(); // 3
        add(&mut v, "shop", "Solo", "", None).unwrap(); // 4
        v
    }

    #[test]
    fn add_validation() {
        let mut v = sample();
        assert!(add(&mut v, "shop", "  ", "", None).is_err());
        assert!(add(&mut v, "shop", "x", "", Some(99)).is_err());
        assert!(add(&mut v, "other", "x", "", Some(1)).is_err());
        assert!(add(&mut v, "shop", "x", "", Some(2)).is_err());
        assert_eq!(v.len(), 4);
        let id = add(&mut v, "shop", "  trimmed ", " d ", Some(1)).unwrap();
        assert_eq!(get(&v, id).unwrap().title, "trimmed");
        assert_eq!(get(&v, id).unwrap().description, "d");
    }

    #[test]
    fn ids_do_not_collide_after_delete() {
        let mut v = sample();
        delete(&mut v, 4).unwrap();
        assert_eq!(add(&mut v, "shop", "n", "", None).unwrap(), 4);
        delete(&mut v, 3).unwrap();
        delete(&mut v, 4).unwrap();
        assert_eq!(add(&mut v, "shop", "n", "", None).unwrap(), 3);
    }

    #[test]
    fn delete_removes_subtasks() {
        let mut v = sample();
        delete(&mut v, 1).unwrap();
        assert_eq!(v.iter().map(|t| t.id).collect::<Vec<_>>(), vec![4]);
        assert!(delete(&mut v, 1).is_err());
    }

    #[test]
    fn assign_rules() {
        let mut v = sample();
        assert!(assign(&mut v, 1, "shop/dev").is_err());
        assign(&mut v, 2, "shop/dev").unwrap();
        let t = get(&v, 2).unwrap();
        assert_eq!(t.status, Status::Doing);
        assert_eq!(t.assignee.as_deref(), Some("shop/dev"));
        set_status(&mut v, 4, Status::Done).unwrap();
        assign(&mut v, 4, "shop/dev").unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Done, "done stays done");
    }

    #[test]
    fn effective_status_and_progress() {
        let mut v = sample();
        let eff = |v: &Vec<Task>, id| effective_status(v, get(v, id).unwrap());
        assert_eq!(eff(&v, 1), Status::Todo);
        assert_eq!(progress(&v, 1), Some((0, 2)));
        assert_eq!(progress(&v, 4), None);
        set_status(&mut v, 2, Status::Doing).unwrap();
        assert_eq!(eff(&v, 1), Status::Doing);
        set_status(&mut v, 2, Status::Done).unwrap();
        assert_eq!(eff(&v, 1), Status::Doing);
        assert_eq!(progress(&v, 1), Some((1, 2)));
        set_status(&mut v, 3, Status::Done).unwrap();
        assert_eq!(eff(&v, 1), Status::Done);
        // The parent's own status field is ignored while it has subtasks.
        set_status(&mut v, 1, Status::Todo).unwrap();
        assert_eq!(eff(&v, 1), Status::Done);
        assert_eq!(eff(&v, 4), Status::Todo);
    }

    #[test]
    fn toggle() {
        let mut v = sample();
        toggle_done(&mut v, 4).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Done);
        toggle_done(&mut v, 4).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Todo);
        let e = toggle_done(&mut v, 1).unwrap_err().to_string();
        assert!(e.contains("follows its subtasks"));
    }

    #[test]
    fn edit_task() {
        let mut v = sample();
        assert!(edit(&mut v, 4, " ", "x").is_err());
        edit(&mut v, 4, " New ", " desc ").unwrap();
        assert_eq!(get(&v, 4).unwrap().title, "New");
        assert_eq!(get(&v, 4).unwrap().description, "desc");
    }

    #[test]
    fn prompts() {
        let mut v = sample();
        let p = prompt_for(&v, get(&v, 4).unwrap());
        assert_eq!(
            p,
            "Task #4: Solo\n\nWhen you have finished, report the result clearly and mention task #4."
        );
        edit(&mut v, 2, "Sub A", "Do it.").unwrap();
        let p = prompt_for(&v, get(&v, 2).unwrap());
        assert_eq!(
            p,
            "Task #2: Sub A\n\nDo it.\n\n(Part of #1: Parent)\n\nWhen you have finished, report the result clearly and mention task #2."
        );
        let p = prompt_for(&v, get(&v, 3).unwrap());
        assert!(p.contains("(Part of #1: Parent)") && !p.contains("Do it."));
    }

    #[test]
    fn file_roundtrip_missing_and_invalid() {
        let dir = std::env::temp_dir().join(format!("agenthome-tasks-{}", std::process::id()));
        let f = dir.join("sub/tasks.json");
        assert!(load(&f).unwrap().is_empty(), "missing file = empty");
        let mut v = sample();
        assign(&mut v, 2, "shop/dev").unwrap();
        save(&f, &v).unwrap();
        assert_eq!(load(&f).unwrap(), v);
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.contains("\"doing\""));
        assert_eq!(s.matches("\"assignee\"").count(), 1);
        assert_eq!(s.matches("\"parent\"").count(), 2);
        std::fs::write(&f, "not json").unwrap();
        assert!(load(&f).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
