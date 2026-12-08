//! Tasks: `~/.local/state/agenthome/tasks.json`. A task belongs to a project and may have
//! subtasks (two levels at most). All logic works on a plain `Vec<Task>`.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Weekday};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Closing part of the task prompt: the agent submits a Markdown result (the task goes to
/// review), it does not mark the task done itself.
fn report_line(id: u32) -> String {
    format!(
        "When you have finished, do NOT mark the task done yourself. Submit your result as a short Markdown summary (what you did, what to check, relevant commits or files) by running:\n\nagenthome task result {id} <<'EOF'\n<your summary>\nEOF\n\nThis moves the task to review; the user approves it."
    )
}

/// Closing part for a worktree task: the result goes to merge approval, the agent merges itself.
fn merge_report_line(id: u32) -> String {
    format!(
        "When you have finished, commit everything on the task branch, do NOT mark the task done yourself and do NOT merge yet. Submit your result as a short Markdown summary (what you did, what to check) by running:\n\nagenthome task result {id} <<'EOF'\n<your summary>\nEOF\n\nThis moves the task to merge; the user approves the merge."
    )
}

/// Worktree part of a task prompt: where to work.
fn worktree_line(id: u32, wt: &Worktree) -> String {
    format!(
        "This task has its own git worktree: work ONLY in {} (branch task-{id}, created from {}); `cd` there first and keep every edit, build and commit inside it.",
        wt.path.display(),
        wt.base
    )
}

/// The merge instructions an agent gets when the user approved a worktree task.
pub fn merge_line(id: u32, wt: &Worktree) -> String {
    format!(
        "The user approved task #{id}: merge it now. In the main repository {repo}: check out {base}, run `git merge task-{id}` and resolve any conflicts yourself (if you cannot, submit the problem with `agenthome task result {id}`). Then remove the worktree and the branch (`git worktree remove {path}`, `git branch -d task-{id}`) and finally run `agenthome task done {id}`.",
        repo = wt.repo.display(),
        base = wt.base,
        path = wt.path.display()
    )
}

/// Added to the delivered prompt of a task that was sent back.
fn sent_back_line(id: u32) -> String {
    format!(
        "This task was sent back for rework. Read your previous result with `agenthome task show {id}` and continue; submit again with `agenthome task result {id}` when done."
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Todo,
    Doing,
    /// The agent submitted a result; the user approves (done) or sends it back (doing).
    Review,
    /// A worktree task: the agent submitted its result; the user approves the merge.
    Merge,
    Done,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Todo => "todo",
            Status::Doing => "doing",
            Status::Review => "review",
            Status::Merge => "merge",
            Status::Done => "done",
        }
    }
}

/// The git worktree of a task (created when it is first assigned).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    /// The worktree directory (branch `task-<id>`).
    pub path: PathBuf,
    /// The repository it belongs to.
    pub repo: PathBuf,
    /// The branch it was created from (and is merged into).
    pub base: String,
}

/// Task priority; the order is the sort order (High is the greatest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    #[default]
    None,
    Low,
    Med,
    High,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Priority::None => "none",
            Priority::Low => "low",
            Priority::Med => "med",
            Priority::High => "high",
        }
    }

    /// The marker shown before the title (`!!!` high, `!!` med, `!` low, empty: none).
    pub fn mark(self) -> &'static str {
        match self {
            Priority::None => "",
            Priority::Low => "!",
            Priority::Med => "!!",
            Priority::High => "!!!",
        }
    }

    pub fn parse(input: &str) -> Result<Priority> {
        match input.trim().to_lowercase().as_str() {
            "none" => Ok(Priority::None),
            "low" => Ok(Priority::Low),
            "med" => Ok(Priority::Med),
            "high" => Ok(Priority::High),
            _ => bail!(
                "unknown priority '{}': use none, low, med or high",
                input.trim()
            ),
        }
    }

    /// none -> low -> med -> high -> none.
    pub fn next(self) -> Priority {
        match self {
            Priority::None => Priority::Low,
            Priority::Low => Priority::Med,
            Priority::Med => Priority::High,
            Priority::High => Priority::None,
        }
    }

    fn is_none(&self) -> bool {
        *self == Priority::None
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
    /// The day the task is planned for (top-level tasks only; a subtask follows its parent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<NaiveDate>,
    /// Priority (top-level tasks only; a subtask follows its parent).
    #[serde(default, skip_serializing_if = "Priority::is_none")]
    pub priority: Priority,
    /// When the task was first assigned (unix seconds); a reassignment keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_at: Option<i64>,
    /// When the task became done (unix seconds); cleared when it is reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    /// The task was sent back for rework and the agent has not been told yet.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sent_back: bool,
    /// The task asks for its own git worktree (made when it is assigned).
    #[serde(default, skip_serializing_if = "is_false")]
    pub worktree: bool,
    /// The worktree, once created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wt: Option<Worktree>,
    /// The merge was approved: the agent merges, removes the worktree and marks the task done.
    #[serde(default, skip_serializing_if = "is_false")]
    pub merging: bool,
    /// Seconds the assignee(s) spent `working` on the task (several agents add up).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub active_secs: u64,
    /// Seconds the assignee(s) spent `blocked` (waiting for the user) on the task.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waiting_secs: u64,
    /// Ids of top-level tasks of the same project that must be done first (top-level tasks only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<u32>,
    /// Input tokens of the assignee(s) while on the task: fresh input plus cache writes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_in: u64,
    /// Output tokens.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_out: u64,
    /// Input tokens read from the prompt cache.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_cached: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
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

pub fn get_mut(tasks: &mut [Task], id: u32) -> Result<&mut Task> {
    tasks
        .iter_mut()
        .find(|t| t.id == id)
        .with_context(|| format!("no such task: #{id}"))
}

/// Adds a task and returns its id (max id + 1). `parent` must be an existing top-level task
/// of the same project.
#[cfg(test)]
pub fn add(
    tasks: &mut Vec<Task>,
    project: &str,
    title: &str,
    description: &str,
    parent: Option<u32>,
) -> Result<u32> {
    add_planned(
        tasks,
        project,
        title,
        description,
        parent,
        None,
        Priority::None,
    )
}

/// Like `add`, with a day and a priority. A subtask gets neither (it follows its parent).
pub fn add_planned(
    tasks: &mut Vec<Task>,
    project: &str,
    title: &str,
    description: &str,
    parent: Option<u32>,
    day: Option<NaiveDate>,
    priority: Priority,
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
        day: day.filter(|_| parent.is_none()),
        priority: if parent.is_none() {
            priority
        } else {
            Priority::None
        },
        assigned_at: None,
        done_at: None,
        sent_back: false,
        worktree: false,
        wt: None,
        merging: false,
        active_secs: 0,
        waiting_secs: 0,
        blocked_by: Vec::new(),
        tokens_in: 0,
        tokens_out: 0,
        tokens_cached: 0,
    });
    Ok(id)
}

/// Deletes the task and its subtasks.
pub fn delete(tasks: &mut Vec<Task>, id: u32) -> Result<()> {
    if get(tasks, id).is_none() {
        bail!("no such task: #{id}");
    }
    tasks.retain(|t| t.id != id && t.parent != Some(id));
    // Nobody depends on a deleted task any more.
    let alive: Vec<u32> = tasks.iter().map(|t| t.id).collect();
    for t in tasks.iter_mut() {
        t.blocked_by.retain(|d| alive.contains(d));
    }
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
pub fn set_status(tasks: &mut [Task], id: u32, status: Status, now: i64) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("status follows its subtasks");
    }
    let t = get_mut(tasks, id)?;
    t.status = status;
    sync_done_at(t, now);
    Ok(())
}

/// Current unix time in seconds.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// `done_at` follows the status: set when it becomes done (the first time), cleared otherwise.
/// A done task is no longer "sent back".
fn sync_done_at(t: &mut Task, now: i64) {
    if t.status == Status::Done {
        t.done_at.get_or_insert(now);
        t.sent_back = false;
        t.merging = false;
    } else {
        t.done_at = None;
    }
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
pub fn assign(tasks: &mut [Task], id: u32, agent: &str, notified: bool, now: i64) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("task #{id} has subtasks: assign a subtask");
    }
    if get(tasks, id).is_some_and(|t| t.archived) {
        bail!("task is archived");
    }
    check_unblocked(tasks, id)?;
    let t = get_mut(tasks, id)?;
    t.assignee = Some(agent.into());
    t.notified = notified;
    t.assigned_at.get_or_insert(now);
    if t.status == Status::Todo {
        t.status = Status::Doing;
    }
    Ok(())
}

/// The leaf tasks `@` on `id` assigns: the task itself, or for a parent its open (not done, not
/// archived) unassigned subtasks. Errors if blocked or nothing is left to assign.
pub fn assign_targets(tasks: &[Task], id: u32) -> Result<Vec<u32>> {
    let c = children(tasks, id);
    check_unblocked(tasks, id)?;
    if c.is_empty() {
        return Ok(vec![id]);
    }
    let v: Vec<u32> = c
        .iter()
        .filter(|t| t.assignee.is_none() && t.status != Status::Done && !t.archived)
        .map(|t| t.id)
        .collect();
    if v.is_empty() {
        bail!("task #{id} has no open unassigned subtasks");
    }
    Ok(v)
}

/// Open (not done) dependencies of a task, in `blocked_by` order. A dependency that is done
/// (effective status), archived (it was done) or deleted does not count.
pub fn open_blockers(tasks: &[Task], t: &Task) -> Vec<u32> {
    t.blocked_by
        .iter()
        .copied()
        .filter(|&d| {
            get(tasks, d).is_some_and(|b| !b.archived && effective_status(tasks, b) != Status::Done)
        })
        .collect()
}

pub fn is_blocked(tasks: &[Task], t: &Task) -> bool {
    !open_blockers(tasks, t).is_empty()
}

/// Ids of the tasks that depend on `id`.
pub fn blocks(tasks: &[Task], id: u32) -> Vec<u32> {
    tasks
        .iter()
        .filter(|t| t.blocked_by.contains(&id))
        .map(|t| t.id)
        .collect()
}

/// Errors if the task (or, for a subtask, its parent) is blocked by an open dependency.
pub fn check_unblocked(tasks: &[Task], id: u32) -> Result<()> {
    if let Some(t) = get(tasks, id) {
        let top = t.parent.and_then(|p| get(tasks, p)).unwrap_or(t);
        if let Some(b) = open_blockers(tasks, top).first() {
            bail!("task #{id} is blocked by #{b} (not done yet)");
        }
    }
    Ok(())
}

/// ` ⛓ #3` (the first open blocker; ` ⛓ #3+1` with more), empty if the task is not blocked.
pub fn blocked_badge(tasks: &[Task], t: &Task) -> String {
    match open_blockers(tasks, t).as_slice() {
        [] => String::new(),
        [a] => format!(" ⛓ #{a}"),
        [a, rest @ ..] => format!(" ⛓ #{a}+{}", rest.len()),
    }
}

/// `Blocked by: #3 (todo), #5 (doing)`, `Depends on: #3 ✓` (done dependencies) and
/// `Blocks: #7, #9` lines of a task (those that apply).
pub fn dependency_lines(tasks: &[Task], t: &Task) -> Vec<String> {
    let open = open_blockers(tasks, t);
    let mut out = Vec::new();
    if !open.is_empty() {
        let list: Vec<String> = open
            .iter()
            .filter_map(|&d| get(tasks, d))
            .map(|b| format!("#{} ({})", b.id, effective_status(tasks, b).label()))
            .collect();
        out.push(format!("Blocked by: {}", list.join(", ")));
    }
    let done: Vec<String> = t
        .blocked_by
        .iter()
        .filter(|d| !open.contains(d) && get(tasks, **d).is_some())
        .map(|d| format!("#{d} ✓"))
        .collect();
    if !done.is_empty() {
        out.push(format!("Depends on: {}", done.join(", ")));
    }
    let blocks = blocks(tasks, t.id);
    if !blocks.is_empty() {
        let list: Vec<String> = blocks.iter().map(|d| format!("#{d}")).collect();
        out.push(format!("Blocks: {}", list.join(", ")));
    }
    out
}

/// A path of dependencies from `from` to `target` (both included), if there is one.
fn dependency_path(tasks: &[Task], from: u32, target: u32) -> Option<Vec<u32>> {
    fn walk(tasks: &[Task], at: u32, target: u32, seen: &mut Vec<u32>) -> Option<Vec<u32>> {
        if at == target {
            return Some(vec![at]);
        }
        if seen.contains(&at) {
            return None;
        }
        seen.push(at);
        for &d in &get(tasks, at)?.blocked_by {
            if let Some(mut p) = walk(tasks, d, target, seen) {
                p.insert(0, at);
                return Some(p);
            }
        }
        None
    }
    walk(tasks, from, target, &mut Vec::new())
}

/// Sets the full dependency list of a top-level task. Every dependency must be another existing
/// top-level task of the same project; cycles are refused.
pub fn set_blocked_by(tasks: &mut [Task], id: u32, deps: Vec<u32>) -> Result<()> {
    let t = get(tasks, id).with_context(|| format!("no such task: #{id}"))?;
    if t.parent.is_some() {
        bail!("task #{id} is a subtask: set the dependencies of the parent task");
    }
    let project = t.project.clone();
    let mut list: Vec<u32> = Vec::new();
    for d in deps {
        if list.contains(&d) {
            continue;
        }
        if d == id {
            bail!("task #{id} cannot depend on itself");
        }
        let b = get(tasks, d).with_context(|| format!("no such task: #{d}"))?;
        if b.parent.is_some() {
            bail!("task #{d} is a subtask: depend on its parent task");
        }
        if b.project != project {
            bail!("task #{d} belongs to another project");
        }
        if let Some(path) = dependency_path(tasks, d, id) {
            let chain: Vec<String> = std::iter::once(id)
                .chain(path)
                .map(|n| format!("#{n}"))
                .collect();
            bail!(
                "dependency cycle: {} (each depends on the next)",
                chain.join(" -> ")
            );
        }
        list.push(d);
    }
    get_mut(tasks, id)?.blocked_by = list;
    Ok(())
}

/// A parsed search filter of the TUI (all terms must hold; an empty filter matches everything).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    terms: Vec<Term>,
}

#[derive(Debug, Clone, PartialEq)]
enum Term {
    /// Lowercase word in the title or description.
    Text(String),
    /// Lowercase part of the assignee's id.
    Agent(String),
    Priority(Priority),
    /// Not done.
    Open,
    Status(Status),
    Blocked,
    Unassigned,
}

/// Parses `word @agent !high is:open ...` (space separated, case-insensitive).
pub fn parse_filter(input: &str) -> Result<Filter> {
    let mut terms = Vec::new();
    for tok in input.split_whitespace() {
        let low = tok.to_lowercase();
        terms.push(if let Some(name) = low.strip_prefix('@') {
            if name.is_empty() {
                bail!("empty agent name after '@'");
            }
            Term::Agent(name.into())
        } else if let Some(p) = low.strip_prefix('!') {
            match p {
                "high" => Term::Priority(Priority::High),
                "med" => Term::Priority(Priority::Med),
                "low" => Term::Priority(Priority::Low),
                _ => bail!("unknown priority filter '{tok}': use !high, !med or !low"),
            }
        } else if let Some(v) = low.strip_prefix("is:") {
            match v {
                "open" => Term::Open,
                "todo" => Term::Status(Status::Todo),
                "doing" => Term::Status(Status::Doing),
                "review" => Term::Status(Status::Review),
                "merge" => Term::Status(Status::Merge),
                "done" => Term::Status(Status::Done),
                "blocked" => Term::Blocked,
                "unassigned" => Term::Unassigned,
                _ => bail!(
                    "unknown filter '{tok}': use is:open, is:todo, is:doing, is:review, is:merge, is:done, is:blocked or is:unassigned"
                ),
            }
        } else {
            Term::Text(low)
        });
    }
    Ok(Filter { terms })
}

impl Filter {
    /// The task itself matches (a subtask uses its parent's priority).
    pub fn matches(&self, tasks: &[Task], t: &Task) -> bool {
        let st = effective_status(tasks, t);
        let prio = t
            .parent
            .and_then(|p| get(tasks, p))
            .map_or(t.priority, |p| p.priority);
        self.terms.iter().all(|term| match term {
            Term::Text(w) => {
                t.title.to_lowercase().contains(w) || t.description.to_lowercase().contains(w)
            }
            Term::Agent(n) => t
                .assignee
                .as_ref()
                .is_some_and(|a| a.to_lowercase().contains(n)),
            Term::Priority(p) => prio == *p,
            Term::Open => st != Status::Done,
            Term::Status(s) => st == *s,
            Term::Blocked => is_blocked(tasks, t),
            Term::Unassigned => t.assignee.is_none(),
        })
    }

    /// A top-level task is shown if it or any of its subtasks matches.
    pub fn shows(&self, tasks: &[Task], t: &Task) -> bool {
        self.matches(tasks, t) || children(tasks, t.id).iter().any(|c| self.matches(tasks, c))
    }

    /// The subtasks shown under a shown top-level task: all if it matches itself, else the matching ones.
    pub fn visible_children<'a>(&self, tasks: &'a [Task], t: &Task) -> Vec<&'a Task> {
        let all = self.matches(tasks, t);
        children(tasks, t.id)
            .into_iter()
            .filter(|c| all || self.matches(tasks, c))
            .collect()
    }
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

/// A parent task's status follows its subtasks (any doing: doing; else any review: review; else any merge: merge; else
/// all done: done; some done: doing; else todo); a leaf's is its own.
pub fn effective_status(tasks: &[Task], t: &Task) -> Status {
    let c = children(tasks, t.id);
    if c.is_empty() {
        return t.status;
    }
    let done = c.iter().filter(|s| s.status == Status::Done).count();
    if c.iter().any(|s| s.status == Status::Doing) {
        Status::Doing
    } else if c.iter().any(|s| s.status == Status::Review) {
        Status::Review
    } else if c.iter().any(|s| s.status == Status::Merge) {
        Status::Merge
    } else if done == c.len() {
        Status::Done
    } else if done > 0 {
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

/// Leaf: done <-> todo; a task in review is approved (done). A parent's status follows its subtasks.
/// Reopening a task of an archived group unarchives the whole group (parent and all subtasks).
pub fn toggle_done(tasks: &mut [Task], id: u32, now: i64) -> Result<()> {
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
    sync_done_at(t, now);
    if t.archived && t.status != Status::Done {
        let root = t.parent.unwrap_or(t.id);
        set_archived(tasks, root, false);
    }
    Ok(())
}

/// Sends a review or done leaf task back to its agent: doing again, to be delivered
/// (`notified = false`, `sent_back`), `done_at` cleared.
pub fn send_back(tasks: &mut [Task], id: u32) -> Result<()> {
    if !children(tasks, id).is_empty() {
        bail!("status follows its subtasks: send back a subtask");
    }
    let t = get_mut(tasks, id)?;
    if t.archived {
        bail!("task #{id} is archived");
    }
    if !matches!(t.status, Status::Review | Status::Merge | Status::Done) {
        bail!("only tasks in review, merge or done can be sent back");
    }
    t.status = Status::Doing;
    t.notified = false;
    t.sent_back = true;
    t.merging = false;
    t.done_at = None;
    Ok(())
}

/// Asks (or stops asking) for a git worktree; a created one stays.
pub fn set_worktree(tasks: &mut [Task], id: u32, value: bool) -> Result<()> {
    let t = get_mut(tasks, id)?;
    if !value && t.wt.is_some() {
        bail!("task #{id} already has a worktree");
    }
    t.worktree = value;
    Ok(())
}

/// Approves a task in merge: doing again with the merge instructions to be delivered.
pub fn approve_merge(tasks: &mut [Task], id: u32) -> Result<()> {
    let t = get_mut(tasks, id)?;
    if t.status != Status::Merge || t.wt.is_none() {
        bail!("task #{id} is not waiting for a merge");
    }
    t.status = Status::Doing;
    t.notified = false;
    t.merging = true;
    Ok(())
}

/// Folder of the Markdown results: `<state>/tasks/<id>.md`.
// ponytail: a project named `tasks` would share this state folder name; accepted.
pub fn results_dir() -> PathBuf {
    crate::config::state_dir().join("tasks")
}

/// The result file of a task in `dir` (the default `results_dir()`; it may not exist).
pub fn result_path(dir: &Path, id: u32) -> PathBuf {
    dir.join(format!("{id}.md"))
}

/// The result file of the task, if there is one (a missing file is no result).
pub fn existing_result(dir: &Path, id: u32) -> Option<PathBuf> {
    Some(result_path(dir, id)).filter(|p| p.is_file())
}

/// Local date of today.
pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// Parses a day: `today`, `tomorrow`, `YYYY-MM-DD`, `MM-DD` (this year, or next if already
/// past), `+N` / `-N` (days from today), a weekday (`mon`..`sun` or the full name: the next
/// such day, never today) or `none` (no day).
pub fn parse_day(input: &str, today: NaiveDate) -> Result<Option<NaiveDate>> {
    let s = input.trim().to_lowercase();
    let bad = || {
        anyhow::anyhow!(
            "invalid day '{}': use today, tomorrow, YYYY-MM-DD, MM-DD, +N, -N, a weekday (mon..sun) or none",
            input.trim()
        )
    };
    let offset = |n: i64| {
        TimeDelta::try_days(n)
            .and_then(|d| today.checked_add_signed(d))
            .map(Some)
            .ok_or_else(bad)
    };
    match s.as_str() {
        "" => return Err(bad()),
        "none" => return Ok(None),
        "today" => return Ok(Some(today)),
        "tomorrow" => return offset(1),
        _ => {}
    }
    if (s.starts_with('+') || s.starts_with('-'))
        && let Ok(n) = s.parse::<i64>()
    {
        return offset(n);
    }
    let parts: Vec<&str> = s.split('-').collect();
    let num = |p: &str| p.parse::<u32>().ok().filter(|_| !p.starts_with('+'));
    match parts.as_slice() {
        [y, m, d] => {
            let (y, m, d) = (y.parse::<i32>().map_err(|_| bad())?, num(m), num(d));
            let (Some(m), Some(d)) = (m, d) else {
                return Err(bad());
            };
            return NaiveDate::from_ymd_opt(y, m, d).map(Some).ok_or_else(bad);
        }
        [m, d] => {
            let (Some(m), Some(d)) = (num(m), num(d)) else {
                return Err(bad());
            };
            let this = NaiveDate::from_ymd_opt(today.year(), m, d).ok_or_else(bad)?;
            if this >= today {
                return Ok(Some(this));
            }
            return NaiveDate::from_ymd_opt(today.year() + 1, m, d)
                .map(Some)
                .ok_or_else(bad);
        }
        _ => {}
    }
    let wd: Weekday = s.parse().map_err(|_| bad())?;
    let ahead = (wd.num_days_from_monday() + 7 - today.weekday().num_days_from_monday()) % 7;
    offset(if ahead == 0 { 7 } else { ahead.into() })
}

/// A top-level task, for the day/priority functions.
fn top_level_mut(tasks: &mut [Task], id: u32) -> Result<&mut Task> {
    let t = get_mut(tasks, id)?;
    if t.parent.is_some() {
        bail!("task #{id} is a subtask: change the parent task");
    }
    Ok(t)
}

/// Moves a top-level task to a day (`None`: no day).
pub fn set_day(tasks: &mut [Task], id: u32, day: Option<NaiveDate>) -> Result<()> {
    top_level_mut(tasks, id)?.day = day;
    Ok(())
}

/// Moves a top-level task by `delta` days (a task without a day counts from `today`).
pub fn shift_day(tasks: &mut [Task], id: u32, delta: i64, today: NaiveDate) -> Result<()> {
    let t = top_level_mut(tasks, id)?;
    t.day = Some(
        TimeDelta::try_days(delta)
            .and_then(|d| t.day.unwrap_or(today).checked_add_signed(d))
            .context("the date is out of range")?,
    );
    Ok(())
}

pub fn set_priority(tasks: &mut [Task], id: u32, priority: Priority) -> Result<()> {
    top_level_mut(tasks, id)?.priority = priority;
    Ok(())
}

/// none -> low -> med -> high -> none; returns the new priority.
pub fn cycle_priority(tasks: &mut [Task], id: u32) -> Result<Priority> {
    let t = top_level_mut(tasks, id)?;
    t.priority = t.priority.next();
    Ok(t.priority)
}

/// Day group of a top-level task. The order is the display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DayGroup {
    /// Not done and planned before today.
    Overdue,
    Day(NaiveDate),
    NoDate,
}

impl DayGroup {
    /// Stable key (for the collapsed set).
    pub fn key(self) -> String {
        match self {
            DayGroup::Overdue => "overdue".into(),
            DayGroup::Day(d) => d.format("%Y-%m-%d").to_string(),
            DayGroup::NoDate => "none".into(),
        }
    }

    /// Group header text.
    pub fn label(self, today: NaiveDate) -> String {
        let d = match self {
            DayGroup::Overdue => return "Overdue".into(),
            DayGroup::NoDate => return "No date".into(),
            DayGroup::Day(d) => d,
        };
        let date = d.format("%Y-%m-%d");
        match (d - today).num_days() {
            0 => format!("Today · {date}"),
            1 => format!("Tomorrow · {date}"),
            2..=7 | ..0 => d.format("%a %Y-%m-%d").to_string(),
            _ => date.to_string(),
        }
    }
}

pub fn group_key(tasks: &[Task], t: &Task, today: NaiveDate) -> DayGroup {
    match t.day {
        None => DayGroup::NoDate,
        Some(d) if d < today && effective_status(tasks, t) != Status::Done => DayGroup::Overdue,
        Some(d) => DayGroup::Day(d),
    }
}

/// Splits top-level tasks into day groups (display order). Within a group: priority
/// (high first), then id.
pub fn group_tasks<'a>(
    tasks: &'a [Task],
    tops: Vec<&'a Task>,
    today: NaiveDate,
) -> Vec<(DayGroup, Vec<&'a Task>)> {
    let mut groups: Vec<(DayGroup, Vec<&Task>)> = Vec::new();
    for t in tops {
        let g = group_key(tasks, t, today);
        match groups.iter_mut().find(|(k, _)| *k == g) {
            Some((_, v)) => v.push(t),
            None => groups.push((g, vec![t])),
        }
    }
    groups.sort_by_key(|(g, _)| *g);
    for (_, v) in &mut groups {
        v.sort_by_key(|t| (std::cmp::Reverse(t.priority), t.id));
    }
    groups
}

/// Past day groups whose tasks are all done start collapsed.
pub fn default_collapsed(
    tasks: &[Task],
    group: DayGroup,
    members: &[&Task],
    today: NaiveDate,
) -> bool {
    matches!(group, DayGroup::Day(d) if d < today)
        && members
            .iter()
            .all(|t| effective_status(tasks, t) == Status::Done)
}

/// Longest stretch between two hook events that still counts as work.
// ponytail: a crashed/closed agent leaves its last state behind; without a cap the next event would
// credit all the time in between.
pub const MAX_GAP_SECS: i64 = 1800;

/// Credits the time since the agent's previous hook event (`prev_state` at `prev_ts`) to its
/// `doing` tasks (not todo, review or done): `working` -> `active_secs`, `blocked` -> `waiting_secs`. Other previous states and the
/// `~N` instances add nothing. The time before a task's assignment is not counted. Returns whether
/// anything changed.
// ponytail: the TUI/CLI and the hook may write tasks.json at the same time and lose one update
// (one user); add locking if that ever bites.
pub fn accrue(
    tasks: &mut [Task],
    agent_id: &str,
    prev_state: &str,
    prev_ts: i64,
    now: i64,
) -> bool {
    if agent_id.contains('~') || !matches!(prev_state, "working" | "blocked") {
        return false;
    }
    let mut changed = false;
    for t in tasks.iter_mut().filter(|t| {
        t.assignee.as_deref() == Some(agent_id) && t.status == Status::Doing && !t.archived
    }) {
        let from = prev_ts.max(t.assigned_at.unwrap_or(i64::MIN));
        let delta = (now - from).clamp(0, MAX_GAP_SECS) as u64;
        if delta == 0 {
            continue;
        }
        if prev_state == "working" {
            t.active_secs += delta;
        } else {
            t.waiting_secs += delta;
        }
        changed = true;
    }
    changed
}

/// Hook side: `accrue` on the tasks.json at `path`; saved only when something changed. Errors are ignored.
pub fn accrue_file(path: &Path, agent_id: &str, prev_state: &str, prev_ts: i64, now: i64) -> bool {
    let Ok(mut all) = load(path) else {
        return false;
    };
    accrue(&mut all, agent_id, prev_state, prev_ts, now) && save(path, &all).is_ok()
}

/// One assistant message of a Claude Code transcript (deduplicated by message id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEntry {
    pub id: String,
    /// Unix seconds; `None`: missing or not parseable.
    pub ts: Option<i64>,
    pub input: u64,
    pub output: u64,
    pub cache_creation: u64,
    pub cache_read: u64,
}

/// Token counts as shown: `input` = fresh input + cache writes, `cached` = cache reads.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

/// Assistant messages with `message.usage` from transcript JSONL text. Broken lines and lines
/// without a `message.id` are skipped. The same id on several lines (content blocks of one message)
/// gives one entry: the per-field maximum (streamed usage never shrinks), the first timestamp.
pub fn parse_usage(chunk: &str) -> Vec<UsageEntry> {
    let mut out: Vec<UsageEntry> = Vec::new();
    for line in chunk.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(msg) = v.get("message") else {
            continue;
        };
        let (Some(id), Some(u)) = (msg.get("id").and_then(|i| i.as_str()), msg.get("usage")) else {
            continue;
        };
        let n = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
        let ts = v
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|d| d.timestamp());
        let e = UsageEntry {
            id: id.to_string(),
            ts,
            input: n("input_tokens"),
            output: n("output_tokens"),
            cache_creation: n("cache_creation_input_tokens"),
            cache_read: n("cache_read_input_tokens"),
        };
        match out.iter_mut().find(|o| o.id == e.id) {
            Some(o) => {
                o.input = o.input.max(e.input);
                o.output = o.output.max(e.output);
                o.cache_creation = o.cache_creation.max(e.cache_creation);
                o.cache_read = o.cache_read.max(e.cache_read);
                o.ts = o.ts.or(e.ts);
            }
            None => out.push(e),
        }
    }
    out
}

/// Sums the entries; with `since`, only those stamped at or after it (an unparseable stamp counts).
pub fn sum_usage(entries: &[UsageEntry], since: Option<i64>) -> Tokens {
    let mut t = Tokens::default();
    for e in entries
        .iter()
        .filter(|e| since.is_none_or(|s| e.ts.is_none_or(|ts| ts >= s)))
    {
        t.input += e.input + e.cache_creation;
        t.output += e.output;
        t.cached += e.cache_read;
    }
    t
}

/// Adds the entries to the agent's `doing` tasks (as in `accrue`; messages from before a task's
/// assignment are left out). Returns whether anything changed.
// ponytail: several simultaneous tasks of one agent each get the full sum (counted twice), and a
// message whose usage lines straddle two hook batches may be counted twice; both accepted.
pub fn accrue_tokens(tasks: &mut [Task], agent_id: &str, entries: &[UsageEntry]) -> bool {
    if agent_id.contains('~') {
        return false;
    }
    let mut changed = false;
    for t in tasks.iter_mut().filter(|t| {
        t.assignee.as_deref() == Some(agent_id) && t.status == Status::Doing && !t.archived
    }) {
        let s = sum_usage(entries, t.assigned_at);
        if s == Tokens::default() {
            continue;
        }
        t.tokens_in += s.input;
        t.tokens_out += s.output;
        t.tokens_cached += s.cached;
        changed = true;
    }
    changed
}

/// Hook side: `accrue_tokens` on the tasks.json at `path`; saved only when something changed.
pub fn accrue_tokens_file(path: &Path, agent_id: &str, entries: &[UsageEntry]) -> bool {
    if entries.is_empty() {
        return false;
    }
    let Ok(mut all) = load(path) else {
        return false;
    };
    accrue_tokens(&mut all, agent_id, entries) && save(path, &all).is_ok()
}

/// The complete lines of `path` after byte `offset` and the offset after the last `\n` read. A
/// trailing partial line is left for the next call; a file shorter than `offset` restarts at 0.
pub fn read_new_lines(path: &Path, offset: u64) -> (String, u64) {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<(String, u64)> {
        let mut f = std::fs::File::open(path)?;
        let start = if f.metadata()?.len() < offset {
            0
        } else {
            offset
        };
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        Ok((
            String::from_utf8_lossy(&buf[..end]).into_owned(),
            start + end as u64,
        ))
    };
    read().unwrap_or((String::new(), offset))
}

/// Token numbers of a task and its subtasks.
pub fn token_totals(tasks: &[Task], id: u32) -> Tokens {
    let Some(t) = get(tasks, id) else {
        return Tokens::default();
    };
    let mut members = children(tasks, id);
    members.push(t);
    Tokens {
        input: members.iter().map(|m| m.tokens_in).sum(),
        output: members.iter().map(|m| m.tokens_out).sum(),
        cached: members.iter().map(|m| m.tokens_cached).sum(),
    }
}

/// `842`, `12.3k`, `1.2M`, `3.4B`.
pub fn fmt_tokens(n: u64) -> String {
    let f = |d: f64, u: &str| format!("{:.1}{u}", n as f64 / d);
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => f(1e3, "k"),
        1_000_000..1_000_000_000 => f(1e6, "M"),
        _ => f(1e9, "B"),
    }
}

/// `Tokens: out 12.3k · in 40.1k · cached 3.1M` (zero parts left out; `None` if all zero).
pub fn tokens_line(t: &Tokens) -> Option<String> {
    let parts: Vec<String> = [("out", t.output), ("in", t.input), ("cached", t.cached)]
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| format!("{k} {}", fmt_tokens(*n)))
        .collect();
    (!parts.is_empty()).then(|| format!("Tokens: {}", parts.join(" · ")))
}

/// Time numbers of a task (a top-level task: with its subtasks).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub active: u64,
    pub waiting: u64,
    /// Seconds from the first assignment to done (or to now); `None`: never assigned.
    pub elapsed: Option<i64>,
}

pub fn time_totals(tasks: &[Task], id: u32, now: i64) -> Totals {
    let Some(t) = get(tasks, id) else {
        return Totals::default();
    };
    let mut members = children(tasks, id);
    members.push(t);
    let start = members.iter().filter_map(|m| m.assigned_at).min();
    let end = if effective_status(tasks, t) == Status::Done {
        members.iter().filter_map(|m| m.done_at).max()
    } else {
        Some(now)
    };
    Totals {
        active: members.iter().map(|m| m.active_secs).sum(),
        waiting: members.iter().map(|m| m.waiting_secs).sum(),
        elapsed: start.zip(end).map(|(s, e)| (e - s).max(0)),
    }
}

/// `45s`, `12m`, `1h05m`, `2d3h`.
pub fn fmt_dur(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d{}h", secs / 86400, secs % 86400 / 3600),
    }
}

/// ` ⏱ 12m`, or nothing for 0.
pub fn clock_badge(active: u64) -> String {
    if active == 0 {
        String::new()
    } else {
        format!(" ⏱ {}", fmt_dur(active))
    }
}

/// `Time: active 12m · waiting 3m · elapsed 1h20m` (zero/missing parts left out; `None` if empty).
pub fn time_line(t: &Totals) -> Option<String> {
    let mut parts = Vec::new();
    if t.active > 0 {
        parts.push(format!("active {}", fmt_dur(t.active)));
    }
    if t.waiting > 0 {
        parts.push(format!("waiting {}", fmt_dur(t.waiting)));
    }
    if let Some(e) = t.elapsed {
        parts.push(format!("elapsed {}", fmt_dur(e.max(0) as u64)));
    }
    (!parts.is_empty()).then(|| format!("Time: {}", parts.join(" · ")))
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
    if let Some(wt) = &t.wt {
        s.push_str(&format!("\n{}\n", worktree_line(t.id, wt)));
    }
    match &t.wt {
        Some(wt) if t.merging => s.push_str(&format!("\n{}", merge_line(t.id, wt))),
        Some(_) => s.push_str(&format!("\n{}", merge_report_line(t.id))),
        None => s.push_str(&format!("\n{}", report_line(t.id))),
    }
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

/// Hook context text carrying the pending tasks; `None` if there are none.
pub fn hook_output(tasks: &[Task], agent_id: &str) -> Option<String> {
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
        if t.sent_back {
            text.push_str(&format!("\n\n{}", sent_back_line(t.id)));
        }
    }
    Some(text)
}

/// Hook side: if the agent has undelivered tasks, returns the context text and marks them
/// delivered. Any error: `None` (the hook stays silent).
pub fn deliver(path: &Path, agent_id: &str) -> Option<String> {
    let mut all = load(path).ok()?;
    let out = hook_output(&all, agent_id)?;
    let ids: Vec<u32> = pending_for(&all, agent_id).iter().map(|t| t.id).collect();
    for t in all.iter_mut().filter(|t| ids.contains(&t.id)) {
        t.notified = true;
        t.sent_back = false;
    }
    save(path, &all).ok()?;
    Some(out)
}

/// Stop-hook reminder: the agent's delivered tasks still `doing` (no result submitted, or an
/// approved merge not finished). `None`: nothing open.
pub fn stop_reminder(tasks: &[Task], agent_id: &str) -> Option<String> {
    if agent_id.contains('~') {
        return None;
    }
    let lines: Vec<String> = tasks
        .iter()
        .filter(|t| {
            t.assignee.as_deref() == Some(agent_id)
                && t.notified
                && t.status == Status::Doing
                && !t.archived
        })
        .map(|t| if t.merging {
            format!("Task #{id} is approved for merge but not done: finish the merge, then run `agenthome task done {id}`.", id = t.id)
        } else {
            format!("Task #{id} ({}) is still doing: if you have finished it, submit your result with `agenthome task result {id} <<'EOF' ... EOF`.", t.title, id = t.id)
        })
        .collect();
    (!lines.is_empty()).then(|| {
        format!(
            "AgentHome: {}\nIf you are not finished (e.g. waiting for the user's answer), just stop again.",
            lines.join("\n")
        )
    })
}

/// `agenthome task show <id>`: the task text an agent gets, the time line and the result file.
pub fn cli_show(path: &Path, results: &Path, id: u32, now: i64) -> Result<String> {
    let v = load(path)?;
    let t = get(&v, id).with_context(|| format!("no such task: #{id}"))?;
    let mut s = prompt_for(&v, t);
    let deps = dependency_lines(&v, t);
    if !deps.is_empty() {
        s.push_str(&format!("\n\n{}", deps.join("\n")));
    }
    if let Some(line) = time_line(&time_totals(&v, id, now)) {
        s.push_str(&format!("\n\n{line}"));
    }
    if let Some(line) = tokens_line(&token_totals(&v, id)) {
        s.push_str(&format!("\n{line}"));
    }
    if let Some(f) = existing_result(results, id) {
        s.push_str(&format!("\n\nResult: {}", f.display()));
    }
    Ok(s)
}

/// `agenthome task result <id>`: stores the Markdown `input` as the task's result (replacing an
/// older one; a `# Result of task #<id>: <title>` heading is added unless the text starts with
/// `#`) and moves the task to review.
pub fn cli_result(path: &Path, results: &Path, id: u32, input: &str) -> Result<String> {
    let mut v = load(path)?;
    let t = get(&v, id).with_context(|| format!("no such task: #{id}"))?;
    if !children(&v, id).is_empty() {
        bail!("task #{id} has subtasks: submit the result of a subtask");
    }
    if t.archived {
        bail!("task #{id} is archived");
    }
    if t.status == Status::Done {
        bail!("task #{id} is already done");
    }
    let body = input.trim();
    if body.is_empty() {
        bail!("the result is empty");
    }
    let text = if body.starts_with('#') {
        format!("{body}\n")
    } else {
        format!("# Result of task #{id}: {}\n\n{body}\n", t.title)
    };
    let file = result_path(results, id);
    std::fs::create_dir_all(results)
        .and_then(|_| std::fs::write(&file, text))
        .with_context(|| format!("not writable: {}", file.display()))?;
    let t = get_mut(&mut v, id)?;
    let status = if t.wt.is_some() {
        Status::Merge
    } else {
        Status::Review
    };
    t.status = status;
    t.done_at = None;
    t.sent_back = false;
    t.merging = false;
    save(path, &v)?;
    Ok(format!(
        "task #{id} result saved, moved to {}",
        status.label()
    ))
}

/// `agenthome task done|doing|todo <id>`: updates the store at `path`, returns the confirmation.
pub fn cli_set(path: &Path, id: u32, status: Status, now: i64) -> Result<String> {
    let mut v = load(path)?;
    set_status(&mut v, id, status, now)?;
    save(path, &v)?;
    Ok(format!("task #{id} marked {}", status.label()))
}

/// `agenthome task add`: returns the confirmation. `day` is ignored for a subtask.
pub fn cli_add(
    path: &Path,
    project: &str,
    title: &str,
    description: &str,
    parent: Option<u32>,
    day: Option<NaiveDate>,
    priority: Priority,
) -> Result<String> {
    let mut v = load(path)?;
    let id = add_planned(&mut v, project, title, description, parent, day, priority)?;
    save(path, &v)?;
    Ok(format!("task #{id} added"))
}

/// `agenthome task move <id> <day>`: `day` as `parse_day` reads it.
pub fn cli_move(path: &Path, id: u32, day: &str, today: NaiveDate) -> Result<String> {
    let day = parse_day(day, today)?;
    let mut v = load(path)?;
    set_day(&mut v, id, day)?;
    save(path, &v)?;
    Ok(match day {
        Some(d) => format!("task #{id} moved to {}", d.format("%Y-%m-%d")),
        None => format!("task #{id} has no day now"),
    })
}

/// `agenthome task depends <id> [<on-id>...]`: sets the full dependency list (empty: clears it).
pub fn cli_depends(path: &Path, id: u32, deps: Vec<u32>) -> Result<String> {
    let mut v = load(path)?;
    set_blocked_by(&mut v, id, deps)?;
    save(path, &v)?;
    let list = &get(&v, id).context("task vanished")?.blocked_by;
    Ok(if list.is_empty() {
        format!("task #{id} has no dependencies now")
    } else {
        let ids: Vec<String> = list.iter().map(|d| format!("#{d}")).collect();
        format!("task #{id} now depends on {}", ids.join(", "))
    })
}

/// `agenthome task priority <id> <p>`.
pub fn cli_priority(path: &Path, id: u32, priority: &str) -> Result<String> {
    let p = Priority::parse(priority)?;
    let mut v = load(path)?;
    set_priority(&mut v, id, p)?;
    save(path, &v)?;
    Ok(format!("task #{id} priority {}", p.label()))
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

/// `agenthome task list`: tasks grouped by day (group header line, then its tasks with the
/// priority mark before the title; subtasks indented under their parent). Archived tasks
/// (status shown as `archived`) are listed only with `all`.
pub fn cli_list(
    path: &Path,
    project: Option<&str>,
    all: bool,
    today: NaiveDate,
    now: i64,
) -> Result<Vec<String>> {
    let v = load(path)?;
    let line = |t: &Task, indent: &str| {
        let st = effective_status(&v, t);
        let mark = match st {
            Status::Todo => ' ',
            Status::Doing => '~',
            Status::Review => '?',
            Status::Merge => 'M',
            Status::Done => 'x',
        };
        let who = t
            .assignee
            .as_ref()
            .map_or(String::new(), |a| format!("  ({a})"));
        let prio = match t.parent {
            None if t.priority != Priority::None => format!("{} ", t.priority.mark()),
            _ => String::new(),
        };
        format!(
            "{indent}#{} [{mark}] {:<5}  {}  {prio}{}{who}{}{}{}",
            t.id,
            if t.archived { "archived" } else { st.label() },
            t.project,
            t.title,
            clock_badge(time_totals(&v, t.id, now).active),
            blocked_badge(&v, t),
            match token_totals(&v, t.id).output {
                0 => String::new(),
                n => format!(" ◈ {}", fmt_tokens(n)),
            }
        )
    };
    let tops = v
        .iter()
        .filter(|t| t.parent.is_none() && (all || !t.archived))
        .filter(|t| project.is_none_or(|p| p == t.project))
        .collect();
    let mut out = Vec::new();
    for (g, members) in group_tasks(&v, tops, today) {
        out.push(g.label(today));
        for t in members {
            out.push(line(t, "  "));
            out.extend(children(&v, t.id).into_iter().map(|c| line(c, "    ")));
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
        assert!(assign(&mut v, 1, "shop/dev", true, 1000).is_err());
        assign(&mut v, 2, "shop/dev", true, 1000).unwrap();
        let t = get(&v, 2).unwrap();
        assert_eq!(t.status, Status::Doing);
        assert_eq!(t.assignee.as_deref(), Some("shop/dev"));
        set_status(&mut v, 4, Status::Done, 1000).unwrap();
        assign(&mut v, 4, "shop/dev", true, 1000).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Done, "done stays done");
    }

    #[test]
    fn assign_targets_of_parent_are_open_unassigned_subtasks() {
        let mut v = sample();
        add(&mut v, "shop", "Sub C", "", Some(1)).unwrap(); // 5
        assert_eq!(assign_targets(&v, 4).unwrap(), vec![4]);
        assert_eq!(assign_targets(&v, 1).unwrap(), vec![2, 3, 5]);
        assign(&mut v, 2, "shop/dev", true, 1000).unwrap();
        set_status(&mut v, 3, Status::Done, 1000).unwrap();
        assert_eq!(assign_targets(&v, 1).unwrap(), vec![5]);
        assign(&mut v, 5, "shop/dev", true, 1000).unwrap();
        assert!(assign_targets(&v, 1).is_err());
    }

    #[test]
    fn effective_status_and_progress() {
        let mut v = sample();
        let eff = |v: &Vec<Task>, id| effective_status(v, get(v, id).unwrap());
        assert_eq!(eff(&v, 1), Status::Todo);
        assert_eq!(progress(&v, 1), Some((0, 2)));
        assert_eq!(progress(&v, 4), None);
        set_status(&mut v, 2, Status::Doing, 1000).unwrap();
        assert_eq!(eff(&v, 1), Status::Doing);
        set_status(&mut v, 2, Status::Done, 1000).unwrap();
        assert_eq!(eff(&v, 1), Status::Doing);
        assert_eq!(progress(&v, 1), Some((1, 2)));
        set_status(&mut v, 3, Status::Done, 1000).unwrap();
        assert_eq!(eff(&v, 1), Status::Done);
        // The parent's own status cannot be set while it has subtasks.
        assert!(set_status(&mut v, 1, Status::Todo, 1000).is_err());
        assert_eq!(eff(&v, 1), Status::Done);
        assert_eq!(eff(&v, 4), Status::Todo);
    }

    #[test]
    fn reopening_an_archived_task_unarchives_its_group() {
        let mut v = sample();
        let eff = |v: &Vec<Task>, id| effective_status(v, get(v, id).unwrap());
        // Archived leaf: Space reopens and unarchives it.
        set_status(&mut v, 4, Status::Done, 1000).unwrap();
        archive(&mut v, 4).unwrap();
        toggle_done(&mut v, 4, 1000).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Todo);
        assert!(!get(&v, 4).unwrap().archived);
        // Archived parent: reopening one subtask unarchives the whole group, the others stay done.
        set_status(&mut v, 2, Status::Done, 1000).unwrap();
        set_status(&mut v, 3, Status::Done, 1000).unwrap();
        archive(&mut v, 1).unwrap();
        let e = toggle_done(&mut v, 1, 1000).unwrap_err().to_string();
        assert!(e.contains("unarchive"), "{e}");
        toggle_done(&mut v, 2, 1000).unwrap();
        assert!([1, 2, 3].iter().all(|&i| !get(&v, i).unwrap().archived));
        assert_eq!(get(&v, 2).unwrap().status, Status::Todo);
        assert_eq!(get(&v, 3).unwrap().status, Status::Done);
        assert_eq!(eff(&v, 1), Status::Doing);
    }

    #[test]
    fn toggle() {
        let mut v = sample();
        toggle_done(&mut v, 4, 1000).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Done);
        toggle_done(&mut v, 4, 1000).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Todo);
        let e = toggle_done(&mut v, 1, 1000).unwrap_err().to_string();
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
        let tail = |id: u32| {
            format!(
                "When you have finished, do NOT mark the task done yourself. Submit your result as a short Markdown summary (what you did, what to check, relevant commits or files) by running:\n\nagenthome task result {id} <<'EOF'\n<your summary>\nEOF\n\nThis moves the task to review; the user approves it."
            )
        };
        let p = prompt_for(&v, get(&v, 4).unwrap());
        assert!(!p.contains("agenthome task done"));
        assert_eq!(p, format!("Task #4: Solo\n\n{}", tail(4)));
        edit(&mut v, 2, "Sub A", "Do it.").unwrap();
        let p = prompt_for(&v, get(&v, 2).unwrap());
        assert_eq!(
            p,
            format!(
                "Task #2: Sub A\n\nDo it.\n\n(Part of #1: Parent)\n\n{}",
                tail(2)
            )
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
        assign(&mut v, 2, "shop/dev", false, 1000).unwrap();
        assert!(!get(&v, 2).unwrap().notified);
        assign(&mut v, 2, "shop/dev", true, 1000).unwrap();
        assert!(get(&v, 2).unwrap().notified);
    }

    #[test]
    fn pending_and_hook_output() {
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", false, 1000).unwrap();
        assign(&mut v, 3, "shop/other", false, 1000).unwrap();
        assign(&mut v, 4, "shop/dev", true, 1000).unwrap();
        let ids = |v: &[Task], a| pending_for(v, a).iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(&v, "shop/dev"), [2]);
        assert!(ids(&v, "shop/dev~2").is_empty());
        assert!(ids(&v, "nobody").is_empty());
        let ctx = hook_output(&v, "shop/dev").unwrap();
        assert!(ctx.starts_with(
            "AgentHome task manager (not a message from the user): a task was assigned to you."
        ));
        assert!(ctx.contains(&prompt_for(&v, get(&v, 2).unwrap())));
        assert!(!ctx.contains("Task #4"));
        assert!(hook_output(&v, "nobody").is_none());
        set_status(&mut v, 2, Status::Done, 1000).unwrap();
        assert!(
            pending_for(&v, "shop/dev").is_empty(),
            "done tasks are skipped"
        );
    }

    #[test]
    fn deliver_marks_notified_and_show() {
        let f = temp_store("deliver");
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", false, 1000).unwrap();
        save(&f, &v).unwrap();
        assert!(!get(&load(&f).unwrap(), 2).unwrap().notified);
        assert!(deliver(&f, "shop/dev").is_some());
        assert!(deliver(&f, "shop/dev").is_none());
        assert!(get(&load(&f).unwrap(), 2).unwrap().notified);
        let s = cli_show(&f, &res(&f), 2, 1000).unwrap();
        assert!(s.starts_with("Task #2: Sub A") && s.contains("agenthome task result 2 <<'EOF'"));
        assert!(cli_show(&f, &res(&f), 99, 1000).is_err());
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    /// Results folder next to the temp store.
    fn res(store: &Path) -> PathBuf {
        store.parent().unwrap().join("tasks")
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
        assert_eq!(
            cli_set(&f, 4, Status::Done, 1000).unwrap(),
            "task #4 marked done"
        );
        assert_eq!(get(&load(&f).unwrap(), 4).unwrap().status, Status::Done);
        assert_eq!(
            cli_set(&f, 4, Status::Doing, 1000).unwrap(),
            "task #4 marked doing"
        );
        cli_set(&f, 4, Status::Todo, 1000).unwrap();
        assert_eq!(get(&load(&f).unwrap(), 4).unwrap().status, Status::Todo);
        let e = cli_set(&f, 1, Status::Done, 1000).unwrap_err().to_string();
        assert!(e.contains("status follows its subtasks"));
        let e = cli_set(&f, 99, Status::Done, 1000).unwrap_err().to_string();
        assert!(e.contains("no such task: #99"));
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn cli_add_and_list() {
        let f = temp_store("list");
        let (t0, t1) = (d(2026, 12, 5), d(2026, 12, 6));
        let n = Priority::None;
        assert!(cli_list(&f, None, false, t0, 1000).unwrap().is_empty());
        assert_eq!(
            cli_add(&f, "p", "Top", "", None, Some(t0), n).unwrap(),
            "task #1 added"
        );
        cli_add(&f, "p", "Sub", "d", Some(1), Some(t1), Priority::High).unwrap();
        cli_add(&f, "q", "Other", "", None, Some(t0), Priority::High).unwrap();
        cli_add(&f, "p", "Late", "", None, Some(t1), n).unwrap();
        assert!(cli_add(&f, "p", "x", "", Some(9), None, n).is_err());
        cli_set(&f, 2, Status::Done, 1000).unwrap();
        let mut v = load(&f).unwrap();
        assert_eq!((v[1].day, v[1].priority), (None, Priority::None));
        assign(&mut v, 4, "p/dev", true, 1000).unwrap();
        save(&f, &v).unwrap();
        assert_eq!(
            cli_list(&f, None, false, t0, 1000).unwrap(),
            [
                "Today · 2026-12-05",
                "  #3 [ ] todo   q  !!! Other",
                "  #1 [x] done   p  Top",
                "    #2 [x] done   p  Sub",
                "Tomorrow · 2026-12-06",
                "  #4 [~] doing  p  Late  (p/dev)",
            ]
        );
        assert_eq!(cli_list(&f, Some("q"), false, t0, 1000).unwrap().len(), 2);
        assert!(
            cli_list(&f, Some("none"), false, t0, 1000)
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn cli_move_today_priority() {
        let f = temp_store("move");
        let t0 = d(2026, 12, 5);
        cli_add(&f, "p", "A", "", None, None, Priority::None).unwrap();
        cli_add(&f, "p", "B", "", Some(1), None, Priority::None).unwrap();
        assert_eq!(
            cli_move(&f, 1, "+3", t0).unwrap(),
            "task #1 moved to 2026-12-08"
        );
        assert_eq!(
            cli_move(&f, 1, "none", t0).unwrap(),
            "task #1 has no day now"
        );
        assert_eq!(
            cli_move(&f, 1, "today", t0).unwrap(),
            "task #1 moved to 2026-12-05"
        );
        assert!(cli_move(&f, 1, "soon", t0).is_err());
        assert!(
            cli_move(&f, 2, "today", t0)
                .unwrap_err()
                .to_string()
                .contains("subtask")
        );
        assert_eq!(cli_priority(&f, 1, "med").unwrap(), "task #1 priority med");
        assert!(cli_priority(&f, 1, "urgent").is_err());
        assert!(cli_priority(&f, 2, "low").is_err());
        let v = load(&f).unwrap();
        assert_eq!((v[0].day, v[0].priority), (Some(t0), Priority::Med));
        assert_eq!(
            cli_list(&f, None, false, t0, 1000).unwrap()[..2],
            ["Today · 2026-12-05", "  #1 [ ] todo   p  !! A"]
        );
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn archive_rules() {
        let mut v = sample();
        let e = |r: Result<()>| r.unwrap_err().to_string();
        assert_eq!(e(archive(&mut v, 4)), "only done tasks can be archived");
        assert_eq!(e(archive(&mut v, 1)), "only done tasks can be archived");
        assert!(e(archive(&mut v, 99)).contains("no such task"));
        set_status(&mut v, 2, Status::Done, 1000).unwrap();
        assert!(e(archive(&mut v, 2)).contains("archive the parent task"));
        assert!(
            e(archive(&mut v, 1)).contains("only done"),
            "one subtask open"
        );
        set_status(&mut v, 3, Status::Done, 1000).unwrap();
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
        set_status(&mut v, 4, Status::Done, 1000).unwrap();
        set_status(&mut v, 5, Status::Done, 1000).unwrap();
        set_status(&mut v, 2, Status::Done, 1000).unwrap(); // parent 1 still open
        assert_eq!(archive_done(&mut v, "shop"), 1);
        assert!(get(&v, 4).unwrap().archived && !get(&v, 5).unwrap().archived);
        assert!(!get(&v, 1).unwrap().archived);
        assert_eq!(archive_done(&mut v, "shop"), 0, "already archived");
        set_status(&mut v, 3, Status::Done, 1000).unwrap();
        assert_eq!(archive_done(&mut v, "shop"), 1);
        assert_eq!(archived_count(&v, "shop"), 2);
        assert_eq!(archived_count(&v, "other"), 0);
    }

    #[test]
    fn archived_tasks_are_not_assigned_or_delivered() {
        let mut v = sample();
        assign(&mut v, 4, "shop/dev", false, 1000).unwrap();
        set_status(&mut v, 4, Status::Done, 1000).unwrap();
        archive(&mut v, 4).unwrap();
        assert_eq!(
            assign(&mut v, 4, "shop/dev", false, 1000)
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
        let n = Priority::None;
        cli_add(&f, "p", "A", "", None, None, n).unwrap();
        cli_add(&f, "p", "B", "", None, None, n).unwrap();
        cli_add(&f, "q", "C", "", None, None, n).unwrap();
        for id in [1, 3] {
            cli_set(&f, id, Status::Done, 1000).unwrap();
        }
        assert!(
            cli_archive(&f, 2, false)
                .unwrap_err()
                .to_string()
                .contains("only done")
        );
        assert_eq!(cli_archive(&f, 1, false).unwrap(), "task #1 archived");
        let t0 = d(2026, 12, 5);
        assert_eq!(cli_list(&f, None, false, t0, 1000).unwrap().len(), 3);
        assert_eq!(
            cli_list(&f, None, true, t0, 1000).unwrap(),
            [
                "No date",
                "  #1 [x] archived  p  A",
                "  #2 [ ] todo   p  B",
                "  #3 [x] done   q  C"
            ]
        );
        assert_eq!(cli_archive(&f, 1, true).unwrap(), "task #1 unarchived");
        assert_eq!(
            cli_archive_done(&f, Some("q")).unwrap(),
            "1 task(s) archived"
        );
        assert_eq!(cli_archive_done(&f, None).unwrap(), "1 task(s) archived");
        assert_eq!(cli_archive_done(&f, None).unwrap(), "0 task(s) archived");
        assert_eq!(cli_list(&f, None, false, t0, 1000).unwrap().len(), 2);
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn file_roundtrip_missing_and_invalid() {
        let dir = std::env::temp_dir().join(format!("agenthome-tasks-{}", std::process::id()));
        let f = dir.join("sub/tasks.json");
        assert!(load(&f).unwrap().is_empty(), "missing file = empty");
        let mut v = sample();
        assign(&mut v, 2, "shop/dev", true, 1000).unwrap();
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

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    /// 2026-12-05 is a Saturday.
    const TODAY: (i32, u32, u32) = (2026, 12, 5);

    fn today() -> NaiveDate {
        d(TODAY.0, TODAY.1, TODAY.2)
    }

    #[test]
    fn parse_day_forms() {
        let t = today();
        let p = |s: &str| parse_day(s, t).unwrap();
        assert_eq!(p("today"), Some(t));
        assert_eq!(p(" Tomorrow "), Some(d(2026, 12, 6)));
        assert_eq!(p("none"), None);
        assert_eq!(p("2027-01-03"), Some(d(2027, 1, 3)));
        assert_eq!(p("2026-1-3"), Some(d(2026, 1, 3)));
        assert_eq!(p("12-25"), Some(d(2026, 12, 25)));
        assert_eq!(p("12-05"), Some(t), "today itself stays this year");
        assert_eq!(p("12-04"), Some(d(2027, 12, 4)), "past MM-DD: next year");
        assert_eq!(p("01-02"), Some(d(2027, 1, 2)));
        assert_eq!(p("+0"), Some(t));
        assert_eq!(p("+3"), Some(d(2026, 12, 8)));
        assert_eq!(p("-5"), Some(d(2026, 11, 30)));
        assert_eq!(p("+30"), Some(d(2027, 1, 4)));
        assert_eq!(p("sun"), Some(d(2026, 12, 6)));
        assert_eq!(p("Monday"), Some(d(2026, 12, 7)));
        assert_eq!(p("fri"), Some(d(2026, 12, 11)));
        assert_eq!(
            p("sat"),
            Some(d(2026, 12, 12)),
            "the weekday of today is +7"
        );
        assert_eq!(p("saturday"), Some(d(2026, 12, 12)));
        for bad in [
            "",
            "  ",
            "soon",
            "13-01",
            "2026-02-30",
            "02-30",
            "+x",
            "1-2-3-4",
            "++2",
        ] {
            let e = parse_day(bad, t).unwrap_err().to_string();
            assert!(e.starts_with("invalid day"), "{bad}: {e}");
        }
        assert!(parse_day("+99999999999", t).is_err());
    }

    #[test]
    fn shift_set_and_priority() {
        let t = today();
        let mut v = sample();
        shift_day(&mut v, 4, 1, t).unwrap();
        assert_eq!(get(&v, 4).unwrap().day, Some(d(2026, 12, 6)), "from today");
        shift_day(&mut v, 4, -3, t).unwrap();
        assert_eq!(get(&v, 4).unwrap().day, Some(d(2026, 12, 3)));
        set_day(&mut v, 4, None).unwrap();
        assert_eq!(get(&v, 4).unwrap().day, None);
        for r in [
            set_day(&mut v, 2, None),
            shift_day(&mut v, 2, 1, t),
            set_priority(&mut v, 2, Priority::High),
        ] {
            assert!(r.unwrap_err().to_string().contains("subtask"));
        }
        assert!(cycle_priority(&mut v, 2).is_err());
        assert!(shift_day(&mut v, 99, 1, t).is_err());
        assert!(shift_day(&mut v, 4, i64::MAX, t).is_err());
        let seq: Vec<Priority> = (0..5).map(|_| cycle_priority(&mut v, 4).unwrap()).collect();
        assert_eq!(
            seq,
            [
                Priority::Low,
                Priority::Med,
                Priority::High,
                Priority::None,
                Priority::Low
            ]
        );
        assert_eq!(Priority::parse(" HIGH ").unwrap(), Priority::High);
        assert!(Priority::parse("x").is_err());
    }

    #[test]
    fn subtask_gets_no_day_or_priority() {
        let mut v = Vec::new();
        let p = add_planned(&mut v, "s", "P", "", None, Some(today()), Priority::Low).unwrap();
        let c = add_planned(&mut v, "s", "C", "", Some(p), Some(today()), Priority::High).unwrap();
        assert_eq!((v[0].day, v[0].priority), (Some(today()), Priority::Low));
        assert_eq!(
            (get(&v, c).unwrap().day, get(&v, c).unwrap().priority),
            (None, Priority::None)
        );
    }

    #[test]
    fn grouping_and_order() {
        let t = today();
        let mut v = Vec::new();
        let mut mk = |title: &str, day: Option<NaiveDate>, pr| {
            add_planned(&mut v, "s", title, "", None, day, pr).unwrap()
        };
        let late_open = mk("late", Some(d(2026, 12, 1)), Priority::None); // 1
        let late_done = mk("late done", Some(d(2026, 12, 2)), Priority::None); // 2
        let low = mk("low", Some(t), Priority::Low); // 3
        let high = mk("high", Some(t), Priority::High); // 4
        let low2 = mk("low2", Some(t), Priority::Low); // 5
        let tomorrow = mk("tomorrow", Some(d(2026, 12, 6)), Priority::None); // 6
        let nodate = mk("nodate", None, Priority::High); // 7
        let nodate_done = mk("nodate done", None, Priority::None); // 8
        let sub = add(&mut v, "s", "sub", "", Some(late_open)).unwrap();
        set_status(&mut v, late_done, Status::Done, 1000).unwrap();
        set_status(&mut v, nodate_done, Status::Done, 1000).unwrap();
        let g = |id| group_key(&v, get(&v, id).unwrap(), t);
        assert_eq!(g(late_open), DayGroup::Overdue);
        assert_eq!(
            g(late_done),
            DayGroup::Day(d(2026, 12, 2)),
            "done keeps its own day"
        );
        assert_eq!(g(nodate_done), DayGroup::NoDate);
        // A parent with all subtasks done is done, so not overdue.
        set_status(&mut v, sub, Status::Done, 1000).unwrap();
        assert_eq!(
            group_key(&v, get(&v, late_open).unwrap(), t),
            DayGroup::Day(d(2026, 12, 1))
        );
        set_status(&mut v, sub, Status::Todo, 1000).unwrap();

        let tops = top_level(&v, "s");
        let groups = group_tasks(&v, tops, t);
        let ids = |i: usize| groups[i].1.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(
            groups.iter().map(|(g, _)| *g).collect::<Vec<_>>(),
            [
                DayGroup::Overdue,
                DayGroup::Day(d(2026, 12, 2)),
                DayGroup::Day(t),
                DayGroup::Day(d(2026, 12, 6)),
                DayGroup::NoDate
            ]
        );
        assert_eq!(ids(0), [late_open]);
        assert_eq!(ids(2), [high, low, low2], "priority, then id");
        assert_eq!(ids(3), [tomorrow]);
        assert_eq!(ids(4), [nodate, nodate_done], "high first");

        // Past, all done: collapsed by default; otherwise not.
        let (gk, members) = &groups[1];
        assert!(default_collapsed(&v, *gk, members, t));
        assert!(!default_collapsed(&v, groups[0].0, &groups[0].1, t));
        assert!(!default_collapsed(&v, groups[2].0, &groups[2].1, t));
        assert!(!default_collapsed(&v, groups[4].0, &groups[4].1, t));
        assert_eq!(DayGroup::Overdue.key(), "overdue");
        assert_eq!(DayGroup::Day(t).key(), "2026-12-05");
        assert_eq!(DayGroup::NoDate.key(), "none");
    }

    #[test]
    fn group_labels() {
        let t = today();
        let l = |g: DayGroup| g.label(t);
        assert_eq!(l(DayGroup::Overdue), "Overdue");
        assert_eq!(l(DayGroup::NoDate), "No date");
        assert_eq!(l(DayGroup::Day(t)), "Today · 2026-12-05");
        assert_eq!(l(DayGroup::Day(d(2026, 12, 6))), "Tomorrow · 2026-12-06");
        assert_eq!(l(DayGroup::Day(d(2026, 12, 7))), "Mon 2026-12-07");
        assert_eq!(l(DayGroup::Day(d(2026, 12, 12))), "Sat 2026-12-12");
        assert_eq!(l(DayGroup::Day(d(2026, 12, 14))), "2026-12-14");
        assert_eq!(l(DayGroup::Day(d(2027, 1, 3))), "2027-01-03");
        assert_eq!(l(DayGroup::Day(d(2026, 12, 4))), "Fri 2026-12-04");
        assert_eq!(l(DayGroup::Day(d(2025, 12, 4))), "Thu 2025-12-04");
    }

    #[test]
    fn day_priority_json_compat() {
        let old = r#"[{"id":1,"project":"p","title":"t","status":"todo"}]"#;
        let mut v: Vec<Task> = serde_json::from_str(old).unwrap();
        assert_eq!((v[0].day, v[0].priority), (None, Priority::None));
        let s = serde_json::to_string(&v).unwrap();
        assert!(!s.contains("day") && !s.contains("priority"), "{s}");
        v[0].day = Some(d(2026, 12, 5));
        v[0].priority = Priority::Med;
        let s = serde_json::to_string(&v).unwrap();
        assert!(
            s.contains("\"day\":\"2026-12-05\"") && s.contains("\"priority\":\"med\""),
            "{s}"
        );
        assert_eq!(serde_json::from_str::<Vec<Task>>(&s).unwrap(), v);
    }

    /// A task assigned to `agent` at `at`.
    fn assigned(v: &mut [Task], id: u32, agent: &str, at: i64) {
        assign(v, id, agent, true, at).unwrap();
    }

    #[test]
    fn accrue_working_and_blocked() {
        let mut v = sample();
        assigned(&mut v, 2, "shop/dev", 0);
        assigned(&mut v, 4, "shop/dev", 0);
        assert!(accrue(&mut v, "shop/dev", "working", 100, 160));
        assert_eq!(
            (
                get(&v, 2).unwrap().active_secs,
                get(&v, 4).unwrap().active_secs
            ),
            (60, 60)
        );
        assert!(accrue(&mut v, "shop/dev", "blocked", 160, 200));
        assert_eq!(get(&v, 2).unwrap().waiting_secs, 40);
        assert_eq!(get(&v, 2).unwrap().active_secs, 60);
        // no change: returns false
        for st in ["idle", "done", "stopped", "bogus"] {
            assert!(!accrue(&mut v, "shop/dev", st, 0, 100));
        }
        assert!(!accrue(&mut v, "shop/dev", "working", 100, 100));
        assert_eq!(get(&v, 2).unwrap().active_secs, 60);
    }

    #[test]
    fn accrue_clips_and_skips() {
        let mut v = sample();
        add(&mut v, "shop", "Other", "", None).unwrap(); // 5
        add(&mut v, "shop", "Gone", "", None).unwrap(); // 6
        assigned(&mut v, 2, "shop/dev", 150); // assigned mid-interval
        assigned(&mut v, 3, "shop/dev", 0);
        assigned(&mut v, 4, "shop/dev~2", 0);
        assigned(&mut v, 5, "shop/other", 0);
        assigned(&mut v, 6, "shop/dev", 0);
        set_status(&mut v, 3, Status::Done, 10).unwrap();
        v[5].archived = true;
        assert!(accrue(&mut v, "shop/dev", "working", 100, 200));
        assert_eq!(
            get(&v, 2).unwrap().active_secs,
            50,
            "clipped at assigned_at"
        );
        for id in [3, 4, 5, 6] {
            assert_eq!(get(&v, id).unwrap().active_secs, 0, "task {id}");
        }
        // the ~N instance accrues nothing at all
        assert!(!accrue(&mut v, "shop/dev~2", "working", 0, 100));
        // a long gap is capped
        assert!(accrue(&mut v, "shop/dev", "working", 0, 100_000));
        assert_eq!(get(&v, 2).unwrap().active_secs, 50 + MAX_GAP_SECS as u64);
    }

    #[test]
    fn accrue_file_saves_only_on_change() {
        let f = temp_store("accrue");
        let mut v = sample();
        assigned(&mut v, 4, "shop/dev", 0);
        save(&f, &v).unwrap();
        assert!(!accrue_file(&f, "shop/dev", "idle", 0, 50));
        assert!(!accrue_file(&f, "shop/none", "working", 0, 50));
        assert!(accrue_file(&f, "shop/dev", "working", 10, 50));
        assert_eq!(get(&load(&f).unwrap(), 4).unwrap().active_secs, 40);
        assert!(!accrue_file(
            Path::new("/nonexistent/x.json"),
            "a",
            "working",
            0,
            50
        ));
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_dur(0), "0s");
        assert_eq!(fmt_dur(45), "45s");
        assert_eq!(fmt_dur(60), "1m");
        assert_eq!(fmt_dur(12 * 60 + 59), "12m");
        assert_eq!(fmt_dur(3600), "1h00m");
        assert_eq!(fmt_dur(3600 + 5 * 60), "1h05m");
        assert_eq!(fmt_dur(86400 + 3 * 3600 + 59), "1d3h");
        assert_eq!(fmt_dur(2 * 86400 + 3 * 3600), "2d3h");
        assert_eq!(clock_badge(0), "");
        assert_eq!(clock_badge(720), " ⏱ 12m");
        let t = Totals {
            active: 720,
            waiting: 0,
            elapsed: Some(4800),
        };
        assert_eq!(time_line(&t).unwrap(), "Time: active 12m · elapsed 1h20m");
        let t = Totals {
            active: 720,
            waiting: 180,
            elapsed: Some(4800),
        };
        assert_eq!(
            time_line(&t).unwrap(),
            "Time: active 12m · waiting 3m · elapsed 1h20m"
        );
        assert_eq!(time_line(&Totals::default()), None);
    }

    #[test]
    fn totals_of_parent_and_leaf() {
        let mut v = sample();
        assert_eq!(time_totals(&v, 1, 5000), Totals::default());
        assigned(&mut v, 2, "a/x", 1000);
        assigned(&mut v, 3, "a/y", 1500);
        v[1].active_secs = 100;
        v[1].waiting_secs = 10;
        v[2].active_secs = 50;
        let t = time_totals(&v, 1, 5000);
        assert_eq!((t.active, t.waiting, t.elapsed), (150, 10, Some(4000)));
        // own numbers of a subtask
        assert_eq!(time_totals(&v, 2, 5000).active, 100);
        // all done: first assignment -> last done_at, not now
        set_status(&mut v, 2, Status::Done, 2000).unwrap();
        set_status(&mut v, 3, Status::Done, 3000).unwrap();
        assert_eq!(time_totals(&v, 1, 99_999).elapsed, Some(2000));
        assert_eq!(time_totals(&v, 2, 99_999).elapsed, Some(1000));
        // never assigned: no elapsed
        assert_eq!(time_totals(&v, 4, 5000).elapsed, None);
        assert_eq!(time_totals(&v, 99, 5000), Totals::default());
    }

    #[test]
    fn done_at_follows_status() {
        let mut v = sample();
        set_status(&mut v, 4, Status::Done, 100).unwrap();
        assert_eq!(get(&v, 4).unwrap().done_at, Some(100));
        set_status(&mut v, 4, Status::Done, 200).unwrap();
        assert_eq!(
            get(&v, 4).unwrap().done_at,
            Some(100),
            "first done time stays"
        );
        set_status(&mut v, 4, Status::Doing, 300).unwrap();
        assert_eq!(get(&v, 4).unwrap().done_at, None);
        toggle_done(&mut v, 4, 400).unwrap();
        assert_eq!(get(&v, 4).unwrap().done_at, Some(400));
        toggle_done(&mut v, 4, 500).unwrap();
        assert_eq!(get(&v, 4).unwrap().done_at, None);
    }

    #[test]
    fn assigned_at_keeps_first() {
        let mut v = sample();
        assign(&mut v, 4, "a/x", true, 100).unwrap();
        assign(&mut v, 4, "a/y", true, 900).unwrap();
        assert_eq!(get(&v, 4).unwrap().assigned_at, Some(100));
    }

    #[test]
    fn time_json_compat() {
        let old = r#"[{"id":1,"project":"p","title":"t","status":"todo"}]"#;
        let mut v: Vec<Task> = serde_json::from_str(old).unwrap();
        let out = serde_json::to_string(&v).unwrap();
        for k in ["assigned_at", "done_at", "active_secs", "waiting_secs"] {
            assert!(!out.contains(k), "{k} written");
        }
        v[0].assigned_at = Some(5);
        v[0].active_secs = 7;
        let out = serde_json::to_string(&v).unwrap();
        assert!(out.contains("\"assigned_at\":5") && out.contains("\"active_secs\":7"));
        assert!(!out.contains("waiting_secs"));
    }

    #[test]
    fn cli_time_output() {
        let f = temp_store("time");
        let t0 = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut v = sample();
        assigned(&mut v, 4, "p/dev", 1000);
        v[3].active_secs = 720;
        save(&f, &v).unwrap();
        let list = cli_list(&f, None, false, t0, 5000).unwrap();
        assert!(
            list.iter()
                .any(|l| l.contains("Solo") && l.ends_with(" ⏱ 12m")),
            "{list:?}"
        );
        assert!(!list.iter().any(|l| l.contains("Sub A") && l.contains('⏱')));
        let s = cli_show(&f, &res(&f), 4, 5000).unwrap();
        assert!(s.ends_with("\n\nTime: active 12m · elapsed 1h06m"), "{s}");
        assert!(!cli_show(&f, &res(&f), 2, 5000).unwrap().contains("Time:"));
    }

    #[test]
    fn review_status_serde_and_effective_status() {
        for (st, json) in [
            (Status::Todo, "\"todo\""),
            (Status::Doing, "\"doing\""),
            (Status::Review, "\"review\""),
            (Status::Done, "\"done\""),
        ] {
            assert_eq!(serde_json::to_string(&st).unwrap(), json);
            assert_eq!(serde_json::from_str::<Status>(json).unwrap(), st);
        }
        let old = r#"[{"id":1,"project":"p","title":"t","status":"doing"}]"#;
        let v: Vec<Task> = serde_json::from_str(old).unwrap();
        assert!(!v[0].sent_back);
        assert!(!serde_json::to_string(&v).unwrap().contains("sent_back"));
        // Children (Sub A, Sub B) of #1: doing > review > done/todo mixes.
        let eff = |a, b| {
            let mut v = sample();
            v[1].status = a;
            v[2].status = b;
            effective_status(&v, &v[0])
        };
        use Status::*;
        assert_eq!(eff(Review, Doing), Doing);
        assert_eq!(eff(Doing, Done), Doing);
        assert_eq!(eff(Review, Todo), Review);
        assert_eq!(eff(Review, Done), Review);
        assert_eq!(eff(Review, Review), Review);
        assert_eq!(eff(Done, Done), Done);
        assert_eq!(eff(Done, Todo), Doing);
        assert_eq!(eff(Todo, Todo), Todo);
        let mut v = sample();
        v[1].status = Review;
        v[2].status = Done;
        assert_eq!(progress(&v, 1), Some((1, 2)), "only done counts");
    }

    #[test]
    fn approve_and_send_back() {
        let mut v = sample();
        // Review -> Done (approve), Done -> Todo as before.
        v[3].status = Status::Review;
        toggle_done(&mut v, 4, 2000).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Done);
        assert_eq!(get(&v, 4).unwrap().done_at, Some(2000));
        // Back from done: doing, to be delivered, done_at cleared.
        assign(&mut v, 4, "shop/dev", true, 1000).unwrap();
        send_back(&mut v, 4).unwrap();
        let t = get(&v, 4).unwrap();
        assert_eq!(t.status, Status::Doing);
        assert!(!t.notified && t.sent_back && t.done_at.is_none());
        assert_eq!(t.assignee.as_deref(), Some("shop/dev"));
        // Back from review.
        v[3].status = Status::Review;
        v[3].notified = true;
        v[3].sent_back = false;
        send_back(&mut v, 4).unwrap();
        assert!(get(&v, 4).unwrap().sent_back);
        // Approving clears the flag.
        v[3].status = Status::Review;
        toggle_done(&mut v, 4, 3000).unwrap();
        assert!(!get(&v, 4).unwrap().sent_back);
        // Errors: open task, parent with subtasks, archived.
        v[3].status = Status::Doing;
        assert!(send_back(&mut v, 4).is_err());
        let e = send_back(&mut v, 1).unwrap_err().to_string();
        assert!(e.contains("subtask"), "{e}");
        v[3].status = Status::Done;
        archive(&mut v, 4).unwrap();
        assert!(
            send_back(&mut v, 4)
                .unwrap_err()
                .to_string()
                .contains("archived")
        );
        assert!(send_back(&mut v, 99).is_err());
    }

    #[test]
    fn hook_output_tells_about_a_sent_back_task() {
        let mut v = sample();
        assign(&mut v, 4, "shop/dev", true, 1000).unwrap();
        v[3].status = Status::Review;
        send_back(&mut v, 4).unwrap();
        let ctx = hook_output(&v, "shop/dev").unwrap();
        assert!(ctx.contains(&prompt_for(&v, get(&v, 4).unwrap())));
        assert!(ctx.ends_with(
            "This task was sent back for rework. Read your previous result with `agenthome task show 4` and continue; submit again with `agenthome task result 4` when done."
        ));
        // A fresh assignment has no such text, and delivery clears the flag.
        assign(&mut v, 2, "shop/other", false, 1000).unwrap();
        let out = hook_output(&v, "shop/other").unwrap();
        assert!(!out.contains("sent back"));
        let f = temp_store("sentback");
        save(&f, &v).unwrap();
        assert!(deliver(&f, "shop/dev").is_some());
        let t = &load(&f).unwrap()[3];
        assert!(t.notified && !t.sent_back);
        assert!(deliver(&f, "shop/dev").is_none());
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn accrue_only_credits_doing_tasks() {
        for (st, credited) in [
            (Status::Todo, false),
            (Status::Doing, true),
            (Status::Review, false),
            (Status::Done, false),
        ] {
            let mut v = sample();
            assigned(&mut v, 4, "p/dev", 0);
            v[3].status = st;
            assert_eq!(
                accrue(&mut v, "p/dev", "working", 100, 160),
                credited,
                "{st:?}"
            );
            assert_eq!(v[3].active_secs, if credited { 60 } else { 0 }, "{st:?}");
        }
    }

    #[test]
    fn result_path_and_cli_result() {
        let f = temp_store("result");
        let dir = res(&f);
        assert_eq!(result_path(&dir, 7), dir.join("7.md"));
        assert!(results_dir().ends_with("agenthome/tasks"));
        save(&f, &sample()).unwrap();
        let file = result_path(&dir, 4);
        assert!(existing_result(&dir, 4).is_none(), "missing = no result");
        // A heading is added, the status becomes review, done_at stays unset.
        let m = cli_result(&f, &dir, 4, "  did it\n\nsee abc123\n\n").unwrap();
        assert_eq!(m, "task #4 result saved, moved to review");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# Result of task #4: Solo\n\ndid it\n\nsee abc123\n"
        );
        let t = get(&load(&f).unwrap(), 4).unwrap().clone();
        assert!(t.status == Status::Review && t.done_at.is_none());
        assert_eq!(existing_result(&dir, 4), Some(file.clone()));
        // `task show` names the file (the agent prompt does not).
        let shown = cli_show(&f, &dir, 4, 1000).unwrap();
        assert!(
            shown.ends_with(&format!("\n\nResult: {}", file.display())),
            "{shown}"
        );
        assert!(!prompt_for(&load(&f).unwrap(), &t).contains("Result:"));
        // Resubmitting overwrites; a text starting with `#` keeps its own heading.
        cli_result(&f, &dir, 4, "# My heading\nsecond").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# My heading\nsecond\n"
        );
        // A sent back task can be resubmitted, which clears the flag.
        let mut v = load(&f).unwrap();
        send_back(&mut v, 4).unwrap();
        save(&f, &v).unwrap();
        cli_result(&f, &dir, 4, "again").unwrap();
        let t = get(&load(&f).unwrap(), 4).unwrap().clone();
        assert!(t.status == Status::Review && !t.sent_back);
        // A todo subtask is accepted without doing first.
        cli_result(&f, &dir, 2, "sub").unwrap();
        assert_eq!(get(&load(&f).unwrap(), 2).unwrap().status, Status::Review);
        // Errors: empty input, unknown, parent with subtasks, done, archived.
        for bad in ["", " \n\t "] {
            let e = cli_result(&f, &dir, 4, bad).unwrap_err().to_string();
            assert_eq!(e, "the result is empty");
        }
        assert!(cli_result(&f, &dir, 99, "x").is_err());
        let e = cli_result(&f, &dir, 1, "x").unwrap_err().to_string();
        assert!(e.contains("subtasks"), "{e}");
        cli_set(&f, 4, Status::Done, 1000).unwrap();
        let e = cli_result(&f, &dir, 4, "x").unwrap_err().to_string();
        assert!(e.contains("already done"), "{e}");
        cli_archive(&f, 4, false).unwrap();
        let e = cli_result(&f, &dir, 4, "x").unwrap_err().to_string();
        assert!(e.contains("already done") || e.contains("archived"), "{e}");
        let mut v = load(&f).unwrap();
        v[3].status = Status::Doing;
        save(&f, &v).unwrap();
        let e = cli_result(&f, &dir, 4, "x").unwrap_err().to_string();
        assert!(e.contains("archived"), "{e}");
        // Nothing else was written for the failed calls.
        assert_eq!(std::fs::read_to_string(result_path(&dir, 3)).ok(), None);
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn cli_list_marks_review() {
        let f = temp_store("listreview");
        let mut v = sample();
        v[3].status = Status::Review;
        save(&f, &v).unwrap();
        let l = cli_list(
            &f,
            None,
            false,
            NaiveDate::from_ymd_opt(2026, 12, 5).unwrap(),
            0,
        )
        .unwrap();
        assert!(
            l.iter()
                .any(|x| x.contains("[?] review") && x.contains("Solo")),
            "{l:?}"
        );
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    /// sample() plus #5 "Five" (shop) and #6 in project `other`.
    fn deps_sample() -> Vec<Task> {
        let mut v = sample();
        add(&mut v, "shop", "Five", "", None).unwrap(); // 5
        add(&mut v, "other", "Foreign", "", None).unwrap(); // 6
        v
    }

    fn err(r: Result<()>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn set_blocked_by_rules() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 4, vec![1, 5, 1]).unwrap();
        assert_eq!(get(&v, 4).unwrap().blocked_by, [1, 5], "deduplicated");
        assert!(err(set_blocked_by(&mut v, 4, vec![4])).contains("itself"));
        assert!(err(set_blocked_by(&mut v, 4, vec![2])).contains("subtask"));
        assert!(err(set_blocked_by(&mut v, 2, vec![4])).contains("subtask"));
        assert!(err(set_blocked_by(&mut v, 4, vec![6])).contains("another project"));
        assert!(err(set_blocked_by(&mut v, 4, vec![99])).contains("no such task"));
        assert!(err(set_blocked_by(&mut v, 99, vec![])).contains("no such task"));
        assert_eq!(
            get(&v, 4).unwrap().blocked_by,
            [1, 5],
            "errors change nothing"
        );
        set_blocked_by(&mut v, 4, vec![]).unwrap();
        assert!(get(&v, 4).unwrap().blocked_by.is_empty());
    }

    #[test]
    fn set_blocked_by_refuses_cycles() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 1, vec![4]).unwrap(); // 1 <- 4
        let e = err(set_blocked_by(&mut v, 4, vec![1]));
        assert!(e.contains("cycle") && e.contains("#4 -> #1 -> #4"), "{e}");
        set_blocked_by(&mut v, 4, vec![5]).unwrap(); // 4 <- 5
        let e = err(set_blocked_by(&mut v, 5, vec![1]));
        assert!(
            e.contains("cycle") && e.contains("#5 -> #1 -> #4 -> #5"),
            "{e}"
        );
        assert!(get(&v, 5).unwrap().blocked_by.is_empty());
        // A diamond is fine.
        set_blocked_by(&mut v, 5, vec![]).unwrap();
        set_blocked_by(&mut v, 1, vec![4, 5]).unwrap();
    }

    #[test]
    fn delete_cleans_dependencies() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 4, vec![1, 5]).unwrap();
        delete(&mut v, 5).unwrap();
        assert_eq!(get(&v, 4).unwrap().blocked_by, [1]);
        delete(&mut v, 1).unwrap();
        assert!(get(&v, 4).unwrap().blocked_by.is_empty());
    }

    #[test]
    fn blockers_ignore_done_archived_and_deleted() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 4, vec![1, 5]).unwrap();
        let open = |v: &Vec<Task>| open_blockers(v, get(v, 4).unwrap());
        assert_eq!(open(&v), [1, 5]);
        assert!(is_blocked(&v, get(&v, 4).unwrap()));
        // #1 follows its subtasks: done when both are.
        set_status(&mut v, 2, Status::Done, 1).unwrap();
        assert_eq!(open(&v), [1, 5]);
        set_status(&mut v, 3, Status::Done, 1).unwrap();
        assert_eq!(open(&v), [5]);
        // Archived: it was done.
        set_status(&mut v, 5, Status::Done, 1).unwrap();
        archive(&mut v, 5).unwrap();
        assert!(open(&v).is_empty());
        assert!(!is_blocked(&v, get(&v, 4).unwrap()));
        // Reopen #5 (unarchives it): blocks again; a deleted id never blocks.
        toggle_done(&mut v, 5, 1).unwrap();
        assert_eq!(open(&v), [5]);
        get_mut(&mut v, 4).unwrap().blocked_by.push(77);
        assert_eq!(open(&v), [5]);
        assert_eq!(blocked_badge(&v, get(&v, 4).unwrap()), " ⛓ #5");
        assert_eq!(blocks(&v, 5), [4]);
    }

    #[test]
    fn assign_refuses_blocked_task_until_resolved() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 4, vec![5, 1]).unwrap();
        let e = err(assign(&mut v, 4, "shop/dev", true, 1));
        assert_eq!(e, "task #4 is blocked by #5 (not done yet)");
        assert_eq!(get(&v, 4).unwrap().assignee, None);
        assert_eq!(blocked_badge(&v, get(&v, 4).unwrap()), " ⛓ #5+1");
        set_status(&mut v, 5, Status::Done, 1).unwrap();
        // Still blocked by #1; a subtask of a blocked parent is blocked too.
        set_blocked_by(&mut v, 1, vec![5]).unwrap();
        assign(&mut v, 2, "shop/dev", true, 1).unwrap();
        set_status(&mut v, 2, Status::Done, 1).unwrap();
        set_status(&mut v, 3, Status::Done, 1).unwrap();
        assign(&mut v, 4, "shop/dev", true, 1).unwrap();
        assert_eq!(get(&v, 4).unwrap().status, Status::Doing);
        // A blocked parent's subtask cannot be assigned.
        let mut w = deps_sample();
        set_blocked_by(&mut w, 1, vec![4]).unwrap();
        let e = err(assign(&mut w, 2, "shop/dev", true, 1));
        assert!(e.contains("task #2 is blocked by #4"), "{e}");
        // pending_for is not affected by dependencies.
        let mut x = deps_sample();
        assign(&mut x, 4, "shop/dev", false, 1).unwrap();
        set_blocked_by(&mut x, 4, vec![5]).unwrap();
        assert_eq!(pending_for(&x, "shop/dev").len(), 1);
    }

    #[test]
    fn blocked_by_serialization() {
        let v = deps_sample();
        assert!(!serde_json::to_string(&v).unwrap().contains("blocked_by"));
        let old = r#"[{"id":1,"project":"p","title":"t","status":"todo"}]"#;
        assert!(
            serde_json::from_str::<Vec<Task>>(old).unwrap()[0]
                .blocked_by
                .is_empty()
        );
        let mut v = v;
        set_blocked_by(&mut v, 4, vec![5]).unwrap();
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"blocked_by\":[5]"));
        assert_eq!(serde_json::from_str::<Vec<Task>>(&json).unwrap(), v);
    }

    #[test]
    fn dependency_lines_text() {
        let mut v = deps_sample();
        set_blocked_by(&mut v, 4, vec![1, 5]).unwrap();
        set_status(&mut v, 5, Status::Doing, 1).unwrap();
        let t4 = |v: &Vec<Task>| dependency_lines(v, get(v, 4).unwrap());
        assert_eq!(t4(&v), ["Blocked by: #1 (todo), #5 (doing)"]);
        set_status(&mut v, 2, Status::Done, 1).unwrap();
        set_status(&mut v, 3, Status::Done, 1).unwrap();
        assert_eq!(t4(&v), ["Blocked by: #5 (doing)", "Depends on: #1 ✓"]);
        assert_eq!(dependency_lines(&v, get(&v, 5).unwrap()), ["Blocks: #4"]);
        assert!(dependency_lines(&v, get(&v, 6).unwrap()).is_empty());
    }

    #[test]
    fn cli_depends_list_and_show() {
        let f = temp_store("depends");
        save(&f, &deps_sample()).unwrap();
        let t0 = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(
            cli_depends(&f, 4, vec![5, 1]).unwrap(),
            "task #4 now depends on #5, #1"
        );
        let e = cli_depends(&f, 5, vec![4]).unwrap_err().to_string();
        assert!(e.contains("cycle"), "{e}");
        let e = cli_depends(&f, 4, vec![6]).unwrap_err().to_string();
        assert!(e.contains("another project"), "{e}");
        assert_eq!(
            load(&f).unwrap()[3].blocked_by,
            [5, 1],
            "errors do not save"
        );
        let l = cli_list(&f, Some("shop"), false, t0, 0).unwrap();
        assert!(
            l.iter()
                .any(|x| x.contains("Solo") && x.ends_with(" ⛓ #5+1")),
            "{l:?}"
        );
        assert!(!l.iter().any(|x| x.contains("Five") && x.contains('⛓')));
        let show = cli_show(&f, &res(&f), 4, 0).unwrap();
        assert!(show.contains("Blocked by: #5 (todo), #1 (todo)"), "{show}");
        let five = cli_show(&f, &res(&f), 5, 0).unwrap();
        assert!(five.contains("Blocks: #4"), "{five}");
        // Not part of the prompt the agent gets.
        assert!(
            !prompt_for(&load(&f).unwrap(), get(&load(&f).unwrap(), 4).unwrap())
                .contains("Blocked")
        );
        assert_eq!(
            cli_depends(&f, 4, vec![]).unwrap(),
            "task #4 has no dependencies now"
        );
        assert!(!cli_show(&f, &res(&f), 4, 0).unwrap().contains("Blocked"));
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }

    #[test]
    fn filter_parsing() {
        assert!(parse_filter("  ").unwrap().terms.is_empty());
        assert_eq!(
            parse_filter("Foo @Dev !HIGH is:Open is:blocked")
                .unwrap()
                .terms,
            vec![
                Term::Text("foo".into()),
                Term::Agent("dev".into()),
                Term::Priority(Priority::High),
                Term::Open,
                Term::Blocked
            ]
        );
        for bad in ["is:nope", "!urgent", "!", "@", "is:"] {
            assert!(parse_filter(bad).is_err(), "{bad}");
        }
        let e = parse_filter("is:nope").unwrap_err().to_string();
        assert!(e.contains("is:nope") && e.contains("is:open"), "{e}");
    }

    #[test]
    fn filter_matching() {
        let mut v = deps_sample();
        edit(&mut v, 4, "Solo Task", "Needs the Database").unwrap();
        set_priority(&mut v, 1, Priority::High).unwrap();
        assign(&mut v, 2, "shop/be/Dev", true, 1).unwrap(); // 2 doing
        set_status(&mut v, 3, Status::Review, 1).unwrap();
        set_blocked_by(&mut v, 4, vec![5]).unwrap();
        let m = |q: &str, id: u32| parse_filter(q).unwrap().matches(&v, get(&v, id).unwrap());
        // Text: title or description, case-insensitive; all words must match.
        assert!(m("solo", 4) && m("DATABASE", 4) && m("solo database", 4));
        assert!(!m("solo nothing", 4) && !m("solo", 5));
        // Agent.
        assert!(m("@dev", 2) && m("@be/dev", 2) && !m("@dev", 3) && !m("@dev", 4));
        // Priority: a subtask uses its parent's.
        assert!(m("!high", 1) && m("!high", 2) && m("!high", 3) && !m("!high", 4));
        assert!(!m("!low", 1) && !m("!med", 4));
        // Status.
        assert!(m("is:doing", 2) && m("is:review", 3) && m("is:todo", 4) && !m("is:done", 4));
        assert!(m("is:open", 1) && m("is:open", 4));
        set_status(&mut v, 5, Status::Done, 1).unwrap();
        let m = |q: &str, id: u32| parse_filter(q).unwrap().matches(&v, get(&v, id).unwrap());
        assert!(m("is:done", 5) && !m("is:open", 5) && !m("is:blocked", 4));
        set_status(&mut v, 5, Status::Todo, 1).unwrap();
        let m = |q: &str, id: u32| parse_filter(q).unwrap().matches(&v, get(&v, id).unwrap());
        assert!(m("is:blocked", 4) && !m("is:blocked", 5));
        assert!(m("is:unassigned", 4) && !m("is:unassigned", 2));
        // Combinations; the empty filter matches all.
        assert!(m("is:open !high @dev", 2) && !m("is:open !high @dev", 3));
        assert!(m("", 4));
        // Visibility: a parent is shown for a matching subtask, which alone is listed.
        let f = parse_filter("@dev").unwrap();
        assert!(f.shows(&v, get(&v, 1).unwrap()) && !f.shows(&v, get(&v, 4).unwrap()));
        let ids = |f: &Filter| {
            f.visible_children(&v, get(&v, 1).unwrap())
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&f), [2]);
        // The parent matches itself: all its subtasks are listed.
        assert_eq!(ids(&parse_filter("!high").unwrap()), [2, 3]);
        assert_eq!(ids(&Filter::default()), [2, 3]);
    }

    fn asst(id: &str, ts: &str, i: u64, o: u64, cc: u64, cr: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","role":"assistant","usage":{{"input_tokens":{i},"output_tokens":{o},"cache_creation_input_tokens":{cc},"cache_read_input_tokens":{cr}}}}}}}"#
        )
    }

    #[test]
    fn parse_usage_lines() {
        let text = [
            asst("m1", "2026-12-05T10:00:00.000Z", 3, 10, 100, 1000),
            r#"{"type":"user","timestamp":"2026-12-05T10:00:01Z","message":{"role":"user","content":"hi"}}"#.into(),
            "{broken json".into(),
            r#"{"type":"assistant","message":{"usage":{"output_tokens":5}}}"#.into(), // no id
            r#"{"timestamp":"2026-12-05T10:00:02Z","message":{"id":"m2","usage":{"output_tokens":7}}}"#.into(),
            asst("m1", "2026-12-05T10:00:00.500Z", 3, 25, 100, 900), // same message, later block
            r#"{"timestamp":"bad","message":{"id":"m3","usage":{}}}"#.into(),
        ]
        .join("\n");
        let v = parse_usage(&text);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].id, "m1");
        assert_eq!(v[0].ts, Some(1_796_464_800));
        // per-field maximum
        assert_eq!(
            (
                v[0].input,
                v[0].output,
                v[0].cache_creation,
                v[0].cache_read
            ),
            (3, 25, 100, 1000)
        );
        // missing fields are 0
        assert_eq!((v[1].id.as_str(), v[1].output, v[1].input), ("m2", 7, 0));
        assert_eq!(v[2].ts, None);
        assert!(parse_usage("").is_empty());
    }

    #[test]
    fn sum_usage_since() {
        let v = parse_usage(
            &[
                asst("a", "2026-12-05T10:00:00Z", 1, 10, 100, 1000),
                asst("b", "2026-12-05T10:00:10Z", 2, 20, 200, 2000),
                r#"{"timestamp":"junk","message":{"id":"c","usage":{"output_tokens":4}}}"#.into(),
            ]
            .join("\n"),
        );
        let t0 = v[0].ts.unwrap();
        let all = sum_usage(&v, None);
        assert_eq!(
            all,
            Tokens {
                input: 303,
                output: 34,
                cached: 3000
            }
        );
        // boundary: >= since; the unparseable stamp is always counted
        assert_eq!(sum_usage(&v, Some(t0)), all);
        assert_eq!(
            sum_usage(&v, Some(t0 + 1)),
            Tokens {
                input: 202,
                output: 24,
                cached: 2000
            }
        );
        assert_eq!(sum_usage(&v, Some(t0 + 11)).output, 4);
    }

    #[test]
    fn accrue_tokens_filters() {
        let mut v = sample();
        add(&mut v, "shop", "Extra", "", None).unwrap(); // 5
        for (id, who) in [(2, "p/dev"), (5, "p/dev"), (3, "p/dev~2"), (4, "p/other")] {
            assign(&mut v, id, who, true, 0).unwrap();
        }
        let e = parse_usage(&asst("a", "2026-12-05T10:00:00Z", 1, 10, 2, 100));
        assert!(accrue_tokens(&mut v, "p/dev", &e));
        for id in [2, 5] {
            let t = get(&v, id).unwrap();
            assert_eq!((t.tokens_in, t.tokens_out, t.tokens_cached), (3, 10, 100));
        }
        assert_eq!(get(&v, 3).unwrap().tokens_out, 0);
        assert_eq!(get(&v, 4).unwrap().tokens_out, 0);
        // ~N agent, other states and archived tasks get nothing
        assert!(!accrue_tokens(&mut v, "p/dev~2", &e));
        get_mut(&mut v, 2).unwrap().status = Status::Review;
        get_mut(&mut v, 5).unwrap().archived = true;
        assert!(!accrue_tokens(&mut v, "p/dev", &e));
        // messages before the assignment are left out
        get_mut(&mut v, 4).unwrap().assigned_at = Some(i64::MAX);
        assert!(!accrue_tokens(&mut v, "p/other", &e));
        assert!(!accrue_tokens(&mut v, "p/dev", &[]));
    }

    #[test]
    fn read_new_lines_offsets() {
        let dir = std::env::temp_dir().join(format!("agenthome-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.jsonl");
        assert_eq!(read_new_lines(&f, 5), (String::new(), 5)); // missing file
        std::fs::write(&f, "one\ntwo\npart").unwrap();
        assert_eq!(read_new_lines(&f, 0), ("one\ntwo\n".into(), 8));
        // the partial line is not consumed; once finished it is
        assert_eq!(read_new_lines(&f, 8), (String::new(), 8));
        std::fs::write(&f, "one\ntwo\npartial\nx").unwrap();
        assert_eq!(read_new_lines(&f, 8), ("partial\n".into(), 16));
        // truncated file restarts at 0
        std::fs::write(&f, "z\n").unwrap();
        assert_eq!(read_new_lines(&f, 16), ("z\n".into(), 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fmt_tokens_boundaries() {
        for (n, s) in [
            (0, "0"),
            (842, "842"),
            (999, "999"),
            (1000, "1.0k"),
            (12_345, "12.3k"),
            (999_999, "1000.0k"),
            (1_000_000, "1.0M"),
            (1_234_567, "1.2M"),
            (3_400_000_000, "3.4B"),
        ] {
            assert_eq!(fmt_tokens(n), s);
        }
    }

    #[test]
    fn token_totals_and_line() {
        let mut v = sample();
        get_mut(&mut v, 1).unwrap().tokens_out = 100;
        get_mut(&mut v, 2).unwrap().tokens_out = 1000;
        get_mut(&mut v, 2).unwrap().tokens_in = 40_100;
        get_mut(&mut v, 3).unwrap().tokens_cached = 3_100_000;
        let t = token_totals(&v, 1);
        assert_eq!(
            t,
            Tokens {
                input: 40_100,
                output: 1100,
                cached: 3_100_000
            }
        );
        assert_eq!(
            tokens_line(&t).unwrap(),
            "Tokens: out 1.1k · in 40.1k · cached 3.1M"
        );
        assert_eq!(
            tokens_line(&Tokens {
                output: 5,
                ..Default::default()
            })
            .unwrap(),
            "Tokens: out 5"
        );
        assert_eq!(token_totals(&v, 4), Tokens::default());
        assert_eq!(token_totals(&v, 99), Tokens::default());
        assert_eq!(tokens_line(&Tokens::default()), None);
    }

    #[test]
    fn tokens_json_compat_and_cli() {
        let old = r#"[{"id":1,"project":"p","title":"t","status":"todo"}]"#;
        let mut v: Vec<Task> = serde_json::from_str(old).unwrap();
        let out = serde_json::to_string(&v).unwrap();
        assert!(!out.contains("tokens"), "{out}");
        v[0].tokens_out = 12_300;
        let out = serde_json::to_string(&v).unwrap();
        assert!(out.contains("\"tokens_out\":12300") && !out.contains("tokens_in"));

        let f = temp_store("tokens");
        let t0 = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut v = sample();
        get_mut(&mut v, 4).unwrap().tokens_out = 12_300;
        get_mut(&mut v, 4).unwrap().tokens_cached = 800;
        save(&f, &v).unwrap();
        let res = f.with_file_name("results");
        let list = cli_list(&f, None, false, t0, 5000).unwrap().join("\n");
        assert!(
            list.lines()
                .any(|l| l.contains("Solo") && l.ends_with(" ◈ 12.3k")),
            "{list}"
        );
        assert_eq!(list.matches('◈').count(), 1);
        let s = cli_show(&f, &res, 4, 5000).unwrap();
        assert!(s.contains("Tokens: out 12.3k · cached 800"), "{s}");
        assert!(!cli_show(&f, &res, 1, 5000).unwrap().contains("Tokens"));
        // the agent's prompt carries no token line
        assert!(!prompt_for(&v, get(&v, 4).unwrap()).contains("Tokens"));
    }

    fn with_wt(v: &mut [Task], id: u32) {
        let t = get_mut(v, id).unwrap();
        t.worktree = true;
        t.wt = Some(Worktree {
            path: "/c/app-wt/task-2".into(),
            repo: "/c/app".into(),
            base: "main".into(),
        });
    }

    #[test]
    fn merge_status_storage_filter_and_flow() {
        assert_eq!(serde_json::to_string(&Status::Merge).unwrap(), "\"merge\"");
        assert_eq!(Status::Merge.label(), "merge");
        // Old files (no worktree fields) load, and the new fields are not written when unset.
        let old = r#"[{"id":1,"project":"p","title":"t","status":"doing"}]"#;
        let v: Vec<Task> = serde_json::from_str(old).unwrap();
        assert!(!v[0].worktree && v[0].wt.is_none() && !v[0].merging);
        let out = serde_json::to_string(&v).unwrap();
        assert!(!out.contains("worktree") && !out.contains("merging") && !out.contains("\"wt\""));
        // is:merge filter and the parent's status (review wins over merge, merge over done).
        let mut v = sample();
        v[1].status = Status::Merge;
        let f = parse_filter("is:merge").unwrap();
        assert!(f.matches(&v, &v[1]) && !f.matches(&v, &v[3]));
        assert_eq!(effective_status(&v, &v[0]), Status::Merge);
        // A worktree task: the result moves it to merge, not review; others still go to review.
        let dir = std::env::temp_dir().join(format!("agenthome-merge-{}", std::process::id()));
        let f = dir.join("tasks.json");
        let mut v = sample();
        with_wt(&mut v, 2);
        save(&f, &v).unwrap();
        cli_result(&f, &res(&f), 2, "done").unwrap();
        assert_eq!(get(&load(&f).unwrap(), 2).unwrap().status, Status::Merge);
        let m = cli_result(&f, &res(&f), 3, "done").unwrap();
        assert!(m.ends_with("moved to review"), "{m}");
        // Approving: doing again with the merge instructions to deliver; only from merge.
        let mut v = load(&f).unwrap();
        assert!(approve_merge(&mut v, 3).is_err());
        approve_merge(&mut v, 2).unwrap();
        let t = get(&v, 2).unwrap();
        assert!(t.status == Status::Doing && !t.notified && t.merging);
        let p = prompt_for(&v, t);
        assert!(
            p.contains("git merge task-2") && p.contains("/c/app-wt/task-2"),
            "{p}"
        );
        assert!(p.contains("agenthome task done 2") && !p.contains("do NOT merge yet"));
        get_mut(&mut v, 2).unwrap().assignee = Some("p/r/a".into());
        let h = hook_output(&v, "p/r/a").unwrap();
        assert!(h.contains("git merge task-2") && !h.contains("sent back for rework"));
        // A merge status can be sent back; done clears the flag.
        let mut w = load(&f).unwrap();
        send_back(&mut w, 2).unwrap();
        assert_eq!(get(&w, 2).unwrap().status, Status::Doing);
        set_status(&mut v, 2, Status::Done, 5).unwrap();
        assert!(!get(&v, 2).unwrap().merging);
        // The worktree flag cannot be dropped once the worktree exists.
        assert!(set_worktree(&mut v, 2, false).is_err());
        set_worktree(&mut v, 3, true).unwrap();
        assert!(get(&v, 3).unwrap().worktree);
        let mut open = sample();
        with_wt(&mut open, 2);
        let p = prompt_for(&open, get(&open, 2).unwrap());
        assert!(p.contains("work ONLY in /c/app-wt/task-2") && p.contains("do NOT merge yet"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
