//! Tasks: `~/.local/state/agenthome/tasks.json`. A task belongs to a project and may have
//! subtasks (two levels at most). All logic works on a plain `Vec<Task>`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Closing sentence of the task prompt: the agent ticks the task off itself.
fn report_line(id: u32) -> String {
    format!(
        "When you have finished, mark this task done by running `agenthome task done {id}`, then report the result clearly."
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Todo,
    Doing,
    Done,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Todo => "todo",
            Status::Doing => "doing",
            Status::Done => "done",
        }
    }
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
    /// The assignee has been told about the task (started with it as first prompt, or the hook
    /// delivered it). Old entries without the field count as delivered.
    #[serde(default = "yes")]
    pub notified: bool,
    /// Archived (top-level tasks only; its subtasks are archived with it).
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn yes() -> bool {
    true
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
        if p.archived {
            bail!("parent task #{pid} is archived");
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
        notified: true,
        archived: false,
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

/// Sets a leaf task's status. A parent's status follows its subtasks.
pub fn set_status(tasks: &mut [Task], id: u32, status: Status) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("status follows its subtasks");
    }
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

/// Assigns a leaf task to an agent; a todo task becomes doing. `notified`: the agent starts with the
/// task text as its first prompt; false: it is already running and the hook must deliver the task.
pub fn assign(tasks: &mut [Task], id: u32, agent: &str, notified: bool) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("task #{id} has subtasks: assign a subtask");
    }
    let t = get_mut(tasks, id)?;
    if t.archived {
        bail!("task is archived");
    }
    t.assignee = Some(agent.into());
    t.notified = notified;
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

/// Sets `archived` on a top-level task and its subtasks.
fn set_archived(tasks: &mut [Task], id: u32, value: bool) {
    for t in tasks
        .iter_mut()
        .filter(|t| t.id == id || t.parent == Some(id))
    {
        t.archived = value;
    }
}

/// Archives a done top-level task together with its subtasks.
pub fn archive(tasks: &mut [Task], id: u32) -> Result<()> {
    let t = get(tasks, id).with_context(|| format!("no such task: #{id}"))?;
    if t.parent.is_some() {
        bail!("task #{id} is a subtask: archive the parent task");
    }
    if t.archived {
        bail!("task #{id} is already archived");
    }
    if effective_status(tasks, t) != Status::Done {
        bail!("only done tasks can be archived");
    }
    set_archived(tasks, id, true);
    Ok(())
}

/// Restores an archived top-level task together with its subtasks.
pub fn unarchive(tasks: &mut [Task], id: u32) -> Result<()> {
    let t = get(tasks, id).with_context(|| format!("no such task: #{id}"))?;
    if t.parent.is_some() {
        bail!("task #{id} is a subtask: unarchive the parent task");
    }
    if !t.archived {
        bail!("task #{id} is not archived");
    }
    set_archived(tasks, id, false);
    Ok(())
}

/// Archives every done, not yet archived top-level task of the project; returns how many.
pub fn archive_done(tasks: &mut [Task], project: &str) -> usize {
    let ids: Vec<u32> = top_level(tasks, project)
        .into_iter()
        .filter(|t| !t.archived && effective_status(tasks, t) == Status::Done)
        .map(|t| t.id)
        .collect();
    ids.iter().for_each(|&id| set_archived(tasks, id, true));
    ids.len()
}

/// Number of archived top-level tasks of the project.
pub fn archived_count(tasks: &[Task], project: &str) -> usize {
    top_level(tasks, project)
        .into_iter()
        .filter(|t| t.archived)
        .count()
}

/// Leaf: done <-> todo. A parent's status follows its subtasks.
/// Reopening a task of an archived group unarchives the whole group (parent and all subtasks).
pub fn toggle_done(tasks: &mut [Task], id: u32) -> Result<()> {
    if !children(tasks, id).is_empty() {
        if get(tasks, id).is_some_and(|t| t.archived) {
            bail!("archived: reopen one of its subtasks, or press A to unarchive");
        }
        bail!("status follows its subtasks");
    }
    let t = get_mut(tasks, id)?;
    t.status = if t.status == Status::Done {
        Status::Todo
    } else {
        Status::Done
    };
    if t.archived && t.status != Status::Done {
        let root = t.parent.unwrap_or(t.id);
        set_archived(tasks, root, false);
    }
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
    s.push_str(&format!("\n{}", report_line(t.id)));
    s
}

/// Open tasks assigned to the agent and not yet delivered. The 2nd+ instances (`~N`) get nothing.
pub fn pending_for<'a>(tasks: &'a [Task], agent_id: &str) -> Vec<&'a Task> {
    if agent_id.contains('~') {
        return Vec::new();
    }
    tasks
        .iter()
        .filter(|t| {
            t.assignee.as_deref() == Some(agent_id)
                && !t.notified
                && t.status != Status::Done
                && !t.archived
        })
        .collect()
}

/// Hook output (JSON for stdout) carrying the pending tasks; `None` if there are none.
pub fn hook_output(tasks: &[Task], agent_id: &str, event: &str) -> Option<String> {
    let pending = pending_for(tasks, agent_id);
    if pending.is_empty() {
        return None;
    }
    let mut text = String::from(
        "AgentHome task manager (not a message from the user): a task was assigned to you.",
    );
    for t in pending {
        text.push_str("\n\n---\n\n");
        text.push_str(&prompt_for(tasks, t));
    }
    Some(
        serde_json::json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})
            .to_string(),
    )
}

/// Hook side: if the agent has undelivered tasks, returns the JSON to print and marks them
/// delivered. Any error: `None` (the hook stays silent).
pub fn deliver(path: &Path, agent_id: &str, event: &str) -> Option<String> {
    let mut all = load(path).ok()?;
    let out = hook_output(&all, agent_id, event)?;
    let ids: Vec<u32> = pending_for(&all, agent_id).iter().map(|t| t.id).collect();
    for t in all.iter_mut().filter(|t| ids.contains(&t.id)) {
        t.notified = true;
    }
    save(path, &all).ok()?;
    Some(out)
}

/// `agenthome task show <id>`: the task text an agent gets.
pub fn cli_show(path: &Path, id: u32) -> Result<String> {
    let v = load(path)?;
    let t = get(&v, id).with_context(|| format!("no such task: #{id}"))?;
    Ok(prompt_for(&v, t))
}

/// `agenthome task done|doing|todo <id>`: updates the store at `path`, returns the confirmation.
pub fn cli_set(path: &Path, id: u32, status: Status) -> Result<String> {
    let mut v = load(path)?;
    set_status(&mut v, id, status)?;
    save(path, &v)?;
    Ok(format!("task #{id} marked {}", status.label()))
}

/// `agenthome task add`: returns the confirmation.
pub fn cli_add(
    path: &Path,
    project: &str,
    title: &str,
    description: &str,
    parent: Option<u32>,
) -> Result<String> {
    let mut v = load(path)?;
    let id = add(&mut v, project, title, description, parent)?;
    save(path, &v)?;
    Ok(format!("task #{id} added"))
}

/// `agenthome task archive|unarchive <id>`: returns the confirmation.
pub fn cli_archive(path: &Path, id: u32, restore: bool) -> Result<String> {
    let mut v = load(path)?;
    if restore {
        unarchive(&mut v, id)?;
    } else {
        archive(&mut v, id)?;
    }
    save(path, &v)?;
    Ok(format!(
        "task #{id} {}",
        if restore { "unarchived" } else { "archived" }
    ))
}

/// `agenthome task archive --done [--project <p>]`: archives every done task (all projects
/// without `project`); returns the confirmation.
pub fn cli_archive_done(path: &Path, project: Option<&str>) -> Result<String> {
    let mut v = load(path)?;
    let mut names: Vec<String> = Vec::new();
    for t in &v {
        if project.is_none_or(|p| p == t.project) && !names.contains(&t.project) {
            names.push(t.project.clone());
        }
    }
    let n: usize = names.iter().map(|p| archive_done(&mut v, p)).sum();
    if n > 0 {
        save(path, &v)?;
    }
    Ok(format!("{n} task(s) archived"))
}

/// `agenthome task list`: one line per task, subtasks indented under their parent. Archived
/// tasks (status shown as `archived`) are listed only with `all`.
pub fn cli_list(path: &Path, project: Option<&str>, all: bool) -> Result<Vec<String>> {
    let v = load(path)?;
    let mut projects: Vec<&str> = Vec::new();
    for t in &v {
        if !projects.contains(&t.project.as_str()) {
            projects.push(&t.project);
        }
    }
    let line = |t: &Task, indent: &str| {
        let st = effective_status(&v, t);
        let mark = match st {
            Status::Todo => ' ',
            Status::Doing => '~',
            Status::Done => 'x',
        };
        let who = t
            .assignee
            .as_ref()
            .map_or(String::new(), |a| format!("  ({a})"));
        format!(
            "{indent}#{} [{mark}] {:<5}  {}  {}{who}",
            t.id,
            if t.archived { "archived" } else { st.label() },
            t.project,
            t.title
        )
    };
    let mut out = Vec::new();
    for p in projects
        .into_iter()
        .filter(|p| project.is_none_or(|q| q == *p))
    {
        for t in top_level(&v, p).into_iter().filter(|t| all || !t.archived) {
            out.push(line(t, ""));
            out.extend(children(&v, t.id).into_iter().map(|c| line(c, "  ")));
        }
    }
    Ok(out)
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
        assert!(assign(&mut v, 1, "shop/dev", true).is_err());
        assign(&mut v, 2, "shop/dev", true).unwrap();
        let t = get(&v, 2).unwrap();
        assert_eq!(t.status, Status::Doing);
        assert_eq!(t.assignee.as_deref(), Some("shop/dev"));
        set_status(&mut v, 4, Status::Done).unwrap();
        assign(&mut v, 4, "shop/dev", true).unwrap();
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
        // The parent's own status cannot be set while it has subtasks.
        assert!(set_status(&mut v, 1, Status::Todo).is_err());
        assert_eq!(eff(&v, 1), Status::Done);
        assert_eq!(eff(&v, 4), Status::Todo);
    }

    #[test]
    fn reopening_an_archived_task_unarchives_its_group() {
        let mut v = sample();
        let eff = |v: &Vec<Task>, id| effective_status(v, get(v, id).unwrap());
        // Archived leaf: Space reopens and unarchives it.
        set_status(&mut v, 4, Status::Done).unwrap();
        archive(&mut v, 4).unwrap();
        toggle_done(&mut v, 4).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Todo);
        assert!(!get(&v, 4).unwrap().archived);
        // Archived parent: reopening one subtask unarchives the whole group, the others stay done.
        set_status(&mut v, 2, Status::Done).unwrap();
        set_status(&mut v, 3, Status::Done).unwrap();
        archive(&mut v, 1).unwrap();
        let e = toggle_done(&mut v, 1).unwrap_err().to_string();
        assert!(e.contains("unarchive"), "{e}");
        toggle_done(&mut v, 2).unwrap();
        assert!([1, 2, 3].iter().all(|&i| !get(&v, i).unwrap().archived));
        assert_eq!(get(&v, 2).unwrap().status, Status::Todo);
        assert_eq!(get(&v, 3).unwrap().status, Status::Done);
        assert_eq!(eff(&v, 1), Status::Doing);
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
        assert!(p.contains("`agenthome task done 4`"));
        assert_eq!(
            p,
            "Task #4: Solo\n\nWhen you have finished, mark this task done by running `agenthome task done 4`, then report the result clearly."
        );
        edit(&mut v, 2, "Sub A", "Do it.").unwrap();
        let p = prompt_for(&v, get(&v, 2).unwrap());
        assert_eq!(
            p,
            "Task #2: Sub A\n\nDo it.\n\n(Part of #1: Parent)\n\nWhen you have finished, mark this task done by running `agenthome task done 2`, then report the result clearly."
        );
        let p = prompt_for(&v, get(&v, 3).unwrap());
        assert!(p.contains("(Part of #1: Parent)") && !p.contains("Do it."));
    }

    #[test]
    fn notified_default_and_assign() {
        let old = r#"[{"id":1,"project":"p","title":"t","status":"todo","assignee":"p/dev"}]"#;
        let v: Vec<Task> = serde_json::from_str(old).unwrap();
        assert!(v[0].notified);
        assert!(
            serde_json::to_string(&v)
                .unwrap()
                .contains("\"notified\":true")
        );
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", false).unwrap();
        assert!(!get(&v, 2).unwrap().notified);
        assign(&mut v, 2, "shop/dev", true).unwrap();
        assert!(get(&v, 2).unwrap().notified);
    }

    #[test]
    fn pending_and_hook_output() {
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", false).unwrap();
        assign(&mut v, 3, "shop/other", false).unwrap();
        assign(&mut v, 4, "shop/dev", true).unwrap();
        let ids = |v: &[Task], a| pending_for(v, a).iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(&v, "shop/dev"), [2]);
        assert!(ids(&v, "shop/dev~2").is_empty());
        assert!(ids(&v, "nobody").is_empty());
        let out = hook_output(&v, "shop/dev", "PostToolUse").unwrap();
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        let h = &j["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PostToolUse");
        let ctx = h["additionalContext"].as_str().unwrap();
        assert!(ctx.starts_with(
            "AgentHome task manager (not a message from the user): a task was assigned to you."
        ));
        assert!(ctx.contains(&prompt_for(&v, get(&v, 2).unwrap())));
        assert!(!ctx.contains("Task #4"));
        assert!(hook_output(&v, "nobody", "PostToolUse").is_none());
        set_status(&mut v, 2, Status::Done).unwrap();
        assert!(
            pending_for(&v, "shop/dev").is_empty(),
            "done tasks are skipped"
        );
    }

    #[test]
    fn deliver_marks_notified_and_show() {
        let f = temp_store("deliver");
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", false).unwrap();
        save(&f, &v).unwrap();
        assert!(!get(&load(&f).unwrap(), 2).unwrap().notified);
        assert!(deliver(&f, "shop/dev", "UserPromptSubmit").is_some());
        assert!(deliver(&f, "shop/dev", "UserPromptSubmit").is_none());
        assert!(get(&load(&f).unwrap(), 2).unwrap().notified);
        let s = cli_show(&f, 2).unwrap();
        assert!(s.starts_with("Task #2: Sub A") && s.contains("`agenthome task done 2`"));
        assert!(cli_show(&f, 99).is_err());
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    fn temp_store(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agenthome-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("tasks.json")
    }

    #[test]
    fn cli_status_commands() {
        let f = temp_store("status");
        save(&f, &sample()).unwrap();
        assert_eq!(cli_set(&f, 4, Status::Done).unwrap(), "task #4 marked done");
        assert_eq!(get(&load(&f).unwrap(), 4).unwrap().status, Status::Done);
        assert_eq!(
            cli_set(&f, 4, Status::Doing).unwrap(),
            "task #4 marked doing"
        );
        cli_set(&f, 4, Status::Todo).unwrap();
        assert_eq!(get(&load(&f).unwrap(), 4).unwrap().status, Status::Todo);
        let e = cli_set(&f, 1, Status::Done).unwrap_err().to_string();
        assert!(e.contains("status follows its subtasks"));
        let e = cli_set(&f, 99, Status::Done).unwrap_err().to_string();
        assert!(e.contains("no such task: #99"));
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn cli_add_and_list() {
        let f = temp_store("list");
        assert!(cli_list(&f, None, false).unwrap().is_empty());
        assert_eq!(cli_add(&f, "p", "Top", "", None).unwrap(), "task #1 added");
        cli_add(&f, "p", "Sub", "d", Some(1)).unwrap();
        cli_add(&f, "q", "Other", "", None).unwrap();
        cli_add(&f, "p", "Late", "", None).unwrap();
        assert!(cli_add(&f, "p", "x", "", Some(9)).is_err());
        cli_set(&f, 2, Status::Done).unwrap();
        let mut v = load(&f).unwrap();
        assign(&mut v, 4, "p/dev", true).unwrap();
        save(&f, &v).unwrap();
        assert_eq!(
            cli_list(&f, None, false).unwrap(),
            [
                "#1 [x] done   p  Top",
                "  #2 [x] done   p  Sub",
                "#4 [~] doing  p  Late  (p/dev)",
                "#3 [ ] todo   q  Other",
            ]
        );
        assert_eq!(cli_list(&f, Some("q"), false).unwrap().len(), 1);
        assert!(cli_list(&f, Some("none"), false).unwrap().is_empty());
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn archive_rules() {
        let mut v = sample();
        let e = |r: Result<()>| r.unwrap_err().to_string();
        assert_eq!(e(archive(&mut v, 4)), "only done tasks can be archived");
        assert_eq!(e(archive(&mut v, 1)), "only done tasks can be archived");
        assert!(e(archive(&mut v, 99)).contains("no such task"));
        set_status(&mut v, 2, Status::Done).unwrap();
        assert!(e(archive(&mut v, 2)).contains("archive the parent task"));
        assert!(
            e(archive(&mut v, 1)).contains("only done"),
            "one subtask open"
        );
        set_status(&mut v, 3, Status::Done).unwrap();
        archive(&mut v, 1).unwrap();
        assert!(v.iter().filter(|t| t.id <= 3).all(|t| t.archived));
        assert!(!get(&v, 4).unwrap().archived);
        assert!(e(archive(&mut v, 1)).contains("already archived"));
        assert!(e(unarchive(&mut v, 2)).contains("unarchive the parent task"));
        assert!(e(unarchive(&mut v, 4)).contains("not archived"));
        assert_eq!(archived_count(&v, "shop"), 1, "only top-level tasks count");
        unarchive(&mut v, 1).unwrap();
        assert!(v.iter().all(|t| !t.archived));
        assert_eq!(archived_count(&v, "shop"), 0);
    }

    #[test]
    fn archive_done_counts_and_filters_by_project() {
        let mut v = sample();
        add(&mut v, "other", "O", "", None).unwrap(); // 5
        set_status(&mut v, 4, Status::Done).unwrap();
        set_status(&mut v, 5, Status::Done).unwrap();
        set_status(&mut v, 2, Status::Done).unwrap(); // parent 1 still open
        assert_eq!(archive_done(&mut v, "shop"), 1);
        assert!(get(&v, 4).unwrap().archived && !get(&v, 5).unwrap().archived);
        assert!(!get(&v, 1).unwrap().archived);
        assert_eq!(archive_done(&mut v, "shop"), 0, "already archived");
        set_status(&mut v, 3, Status::Done).unwrap();
        assert_eq!(archive_done(&mut v, "shop"), 1);
        assert_eq!(archived_count(&v, "shop"), 2);
        assert_eq!(archived_count(&v, "other"), 0);
    }

    #[test]
    fn archived_tasks_are_not_assigned_or_delivered() {
        let mut v = sample();
        assign(&mut v, 4, "shop/dev", false).unwrap();
        set_status(&mut v, 4, Status::Done).unwrap();
        archive(&mut v, 4).unwrap();
        assert_eq!(
            assign(&mut v, 4, "shop/dev", false)
                .unwrap_err()
                .to_string(),
            "task is archived"
        );
        get_mut(&mut v, 4).unwrap().status = Status::Doing;
        assert!(pending_for(&v, "shop/dev").is_empty());
    }

    #[test]
    fn archived_json_compat() {
        let old = r#"[{"id":1,"project":"p","title":"t","status":"done"}]"#;
        let mut v: Vec<Task> = serde_json::from_str(old).unwrap();
        assert!(!v[0].archived);
        assert!(!serde_json::to_string(&v).unwrap().contains("archived"));
        v[0].archived = true;
        assert!(
            serde_json::to_string(&v)
                .unwrap()
                .contains("\"archived\":true")
        );
    }

    #[test]
    fn cli_archive_and_list_all() {
        let f = temp_store("archive");
        cli_add(&f, "p", "A", "", None).unwrap();
        cli_add(&f, "p", "B", "", None).unwrap();
        cli_add(&f, "q", "C", "", None).unwrap();
        for id in [1, 3] {
            cli_set(&f, id, Status::Done).unwrap();
        }
        assert!(
            cli_archive(&f, 2, false)
                .unwrap_err()
                .to_string()
                .contains("only done")
        );
        assert_eq!(cli_archive(&f, 1, false).unwrap(), "task #1 archived");
        assert_eq!(cli_list(&f, None, false).unwrap().len(), 2);
        assert_eq!(
            cli_list(&f, None, true).unwrap(),
            [
                "#1 [x] archived  p  A",
                "#2 [ ] todo   p  B",
                "#3 [x] done   q  C"
            ]
        );
        assert_eq!(cli_archive(&f, 1, true).unwrap(), "task #1 unarchived");
        assert_eq!(
            cli_archive_done(&f, Some("q")).unwrap(),
            "1 task(s) archived"
        );
        assert_eq!(cli_archive_done(&f, None).unwrap(), "1 task(s) archived");
        assert_eq!(cli_archive_done(&f, None).unwrap(), "0 task(s) archived");
        assert_eq!(cli_list(&f, None, false).unwrap().len(), 1);
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn file_roundtrip_missing_and_invalid() {
        let dir = std::env::temp_dir().join(format!("agenthome-tasks-{}", std::process::id()));
        let f = dir.join("sub/tasks.json");
        assert!(load(&f).unwrap().is_empty(), "missing file = empty");
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", true).unwrap();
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
