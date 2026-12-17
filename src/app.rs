//! TUI state and key handling.

use crate::config::{self, Agent, Config, Prompt, Settings, prompts_path, types_path};
use crate::prefs::{self, OpenMode, Prefs};
use crate::tasks::{self, DayGroup, Priority, Status, Task};
use crate::{editor, launch, tmux, worktree};
use anyhow::{Result, anyhow, bail};
use chrono::NaiveDate;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const REFRESH: Duration = Duration::from_secs(2);

/// A visible row of the tree (indexes into the config).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// The project row (first in the tab); its agents are the project-level ones.
    Project(usize),
    /// The non-interactive `Repos` section header (after the project-level agents).
    ReposHeader(usize),
    /// Project-level agent (no repo).
    ProjectAgent(usize, usize),
    /// Additional running instance of a project-level agent.
    ProjectInstance(usize, usize, u32),
    Repo(usize, usize),
    Agent(usize, usize, usize),
    /// An additional (2nd, 3rd, …) running instance of the agent.
    Instance(usize, usize, usize, u32),
    /// The `Tasks` section header (after the repos); selectable because `a` lives on it.
    TasksHeader(usize),
    /// A day group header inside the Tasks section (collapsible).
    DayGroup(usize, DayGroup),
    /// A task (top-level or subtask) of the project, by id.
    Task(usize, u32),
}

impl Node {
    /// Section headers other than the project row cannot be selected.
    fn selectable(self) -> bool {
        !matches!(self, Node::ReposHeader(_))
    }
}

/// Key of a collapsed top-level task in `App::collapsed`.
fn task_key(id: u32) -> String {
    format!("task:{id}")
}

/// Key of a day group in `App::collapsed` / `App::day_open`.
fn day_key(project: &str, g: DayGroup) -> String {
    format!("day:{project}:{}", g.key())
}

/// Next selectable row from `from` in direction `dir` (+1/-1), wrapping around.
/// Returns `from` if no other row is selectable.
fn next_selectable(rows: &[Node], from: usize, dir: i32) -> usize {
    let n = rows.len();
    let mut i = from;
    for _ in 0..n {
        i = if dir >= 0 {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        if rows[i].selectable() {
            return i;
        }
    }
    from
}

/// State of the "new agent" popup: type first, then name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Type,
    Name,
    Prompt,
}

pub struct Create {
    /// `project` or `project/repo`.
    pub scope: String,
    pub types: Vec<String>,
    pub sel: usize,
    pub step: Step,
    pub name: String,
    /// First prompt; empty = none.
    pub prompt: String,
}

/// Which field of the task popup is being typed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TaskField {
    Title,
    Description,
    /// The "separate worktree" checkbox.
    Worktree,
}

/// State of the new/edit task popup.
pub struct TaskForm {
    pub project: String,
    /// New task: its parent. Edit: unused.
    pub parent: Option<u32>,
    /// Some: editing this task.
    pub edit: Option<u32>,
    pub field: TaskField,
    pub title: String,
    pub description: String,
    /// New top-level task: its day.
    pub day: Option<NaiveDate>,
    /// The task gets its own git worktree when assigned.
    pub worktree: bool,
}

/// State of the "move task to another day" popup (one text field).
pub struct DayForm {
    pub task: u32,
    pub input: String,
    /// The first typed character replaces the prefilled text.
    pub fresh: bool,
}

/// The channel popup (`c`): a channel's members and messages, and the user's input line.
pub struct ChannelView {
    pub channel: String,
    pub messages: Vec<crate::channel::Message>,
    pub input: String,
    /// Lines scrolled up from the newest message.
    pub scroll: u16,
    mtime: Option<SystemTime>,
}

impl ChannelView {
    fn new(channel: String) -> Self {
        Self {
            messages: crate::channel::messages(&channel),
            mtime: mtime(&crate::channel::file(&channel)),
            channel,
            input: String::new(),
            scroll: 0,
        }
    }

    /// Re-reads the messages when the channel file changed.
    fn reload(&mut self) {
        let m = mtime(&crate::channel::file(&self.channel));
        if m != self.mtime {
            self.mtime = m;
            self.messages = crate::channel::messages(&self.channel);
        }
    }
}

/// Vim-like `/` search of the list popups: `/` types a pattern (the selection follows the first
/// match), Enter keeps it, Esc cancels, `n` / `N` jump to the next / previous match.
#[derive(Default)]
pub struct ListSearch {
    /// The searched list (its labels joined): `n` / `N` only repeat on the same list.
    sig: String,
    pub query: String,
    pub typing: bool,
    /// Selection when `/` was pressed.
    orig: usize,
}

/// Index of the first label containing `q` (case-insensitive), starting at `from` and stepping by `dir`, wrapping.
fn find_match(labels: &[String], q: &str, from: usize, dir: isize) -> Option<usize> {
    let (n, q) = (labels.len() as isize, q.to_lowercase());
    (0..n)
        .map(|i| (from as isize + dir * i).rem_euclid(n) as usize)
        .find(|&i| labels[i].to_lowercase().contains(&q))
}

impl ListSearch {
    /// Handles a key of a list popup showing `labels` with selection `sel`; `true`: the key was used.
    fn key(&mut self, labels: &[String], sel: &mut usize, code: KeyCode) -> bool {
        let n = labels.len();
        if n == 0 {
            return false;
        }
        if self.typing {
            match code {
                KeyCode::Char(c) => self.query.push(c),
                KeyCode::Backspace if !self.query.is_empty() => {
                    self.query.pop();
                }
                KeyCode::Enter => {
                    self.typing = false;
                    return true;
                }
                // Esc, or Backspace on an empty pattern: back to where it started.
                KeyCode::Esc | KeyCode::Backspace => {
                    self.typing = false;
                    self.query.clear();
                    *sel = self.orig;
                    return true;
                }
                _ => return true,
            }
            *sel = find_match(labels, &self.query, self.orig, 1).unwrap_or(self.orig);
            return true;
        }
        let sig = labels.join("\n");
        match code {
            KeyCode::Char('/') => {
                *self = ListSearch {
                    sig,
                    query: String::new(),
                    typing: true,
                    orig: (*sel).min(n - 1),
                };
                true
            }
            KeyCode::Char(c @ ('n' | 'N')) if self.sig == sig && !self.query.is_empty() => {
                let (from, dir) = if c == 'n' {
                    ((*sel + 1) % n, 1)
                } else {
                    ((*sel + n - 1) % n, -1)
                };
                if let Some(i) = find_match(labels, &self.query, from, dir) {
                    *sel = i;
                }
                true
            }
            _ => false,
        }
    }
}

/// State of the one-line filter popup.
pub struct FilterForm {
    pub input: String,
}

/// State of the add project / add repo popup (opened from the project picker).
pub struct ProjectForm {
    /// None: new project; Some(i): new repo of project `i`.
    pub project: Option<usize>,
    /// false: typing the directory, true: typing the name.
    pub naming: bool,
    pub dir: String,
    pub name: String,
    /// Opened from the project picker: Esc goes back to it.
    pub from_menu: bool,
}

/// State of the dependencies popup of a top-level task.
pub struct DepsForm {
    pub task: u32,
    /// The other non-archived top-level tasks of the project (shown rows).
    pub items: Vec<u32>,
    pub checked: HashSet<u32>,
    pub sel: usize,
    /// Existing dependencies that are not listed (archived): kept on save.
    keep: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AssignStep {
    /// Pick an existing agent (or `+ New agent…`, the last item).
    Agent,
    Scope,
    Type,
    Name,
}

/// State of the assign-task popup.
pub struct Assign {
    pub task: u32,
    /// Opened right after the task was created: Esc leaves it unassigned.
    pub fresh: bool,
    pub step: AssignStep,
    /// Ids of the project's agents.
    pub agents: Vec<String>,
    /// `project` and `project/repo` scopes.
    pub scopes: Vec<String>,
    pub types: Vec<String>,
    /// Selected row of the current list (agent, scope or type step).
    pub sel: usize,
    pub scope_sel: usize,
    pub type_sel: usize,
    pub name: String,
}

/// State of the settings popup.
pub struct SettingsMenu {
    /// 0 = config file, 1 = Headroom, 2 = editor command, 3 = Markdown viewer, 4 = open mode,
    /// 5 = diff command, 6 = lazygit, 7 = idle auto-stop, 8 = idle minutes.
    pub sel: usize,
    /// Text being typed for the config file, editor, viewer or diff row.
    pub editing: Option<String>,
}

/// Clickable areas of the last frame (filled by `ui::draw`).
#[derive(Default)]
pub struct Hits {
    /// Row lists: (area with border, first row index, row count, scroll offset).
    pub lists: Vec<(Rect, usize, usize, usize)>,
}

pub struct App {
    pub hits: RefCell<Hits>,
    pub prefs: Prefs,
    /// The settings popup, if open.
    pub settings: Option<SettingsMenu>,
    /// The `?` key help popup is open.
    pub help: bool,
    /// The config file menu (`C`): selected row of `config_files()`.
    pub config_menu: Option<usize>,
    /// The predefined prompts popup (`P`): the prompts and the selected row.
    pub prompt_menu: Option<(Vec<Prompt>, usize)>,
    /// Sessions opened this run, most recent last (`H` lists them newest first).
    history: Vec<String>,
    /// The history popup (`H`).
    pub history_menu: Option<HistoryMenu>,
    pub config_path: PathBuf,
    pub config: Option<Config>,
    pub load_error: Option<String>,
    /// Index of the selected project.
    pub tab: usize,
    /// The project picker popup (selected index), if open.
    pub project_menu: Option<usize>,
    /// The add project / add repo popup, if open.
    pub project_form: Option<ProjectForm>,
    /// Candidates of the last ambiguous path completion (Tab), shown under the path field.
    pub path_hints: Vec<String>,
    /// Selected entry of the path completion dropdown.
    pub hint_sel: usize,
    pub selected: usize,
    pub running: HashSet<String>,
    /// RSS (KiB) per tmux session, from the last refresh.
    pub mem: HashMap<String, u64>,
    pub message: Option<(String, bool)>, // (text, is_error)
    /// Id of the instance to stop (`p/r/dev` or `p/r/dev~2`), awaiting confirmation.
    pub confirm_stop: Option<String>,
    /// Id of the running instance to restart with a fresh conversation, awaiting confirmation.
    pub confirm_fresh: Option<String>,
    /// Id of the stopped instance whose saved session is to be forgotten, awaiting confirmation.
    pub confirm_forget: Option<String>,
    /// The new-agent popup, if open.
    pub creating: Option<Create>,
    /// Id of the agent to delete, awaiting confirmation.
    pub confirm_delete: Option<String>,
    /// The new/edit task popup, if open.
    pub task_form: Option<TaskForm>,
    /// The move-to-day popup, if open.
    pub day_form: Option<DayForm>,
    /// The assign-task popup, if open.
    pub assigning: Option<Assign>,
    /// `/` search state of the list popups.
    pub search: ListSearch,
    /// The filter popup, if open.
    pub filter_form: Option<FilterForm>,
    /// The channel popup, if open.
    pub channel_view: Option<ChannelView>,
    /// The dependencies popup, if open.
    pub deps_form: Option<DepsForm>,
    /// Active Tasks filter (not persisted; empty: none). Always valid for `tasks::parse_filter`.
    pub filter: String,
    /// Id of the task to delete, awaiting confirmation.
    pub confirm_delete_task: Option<u32>,
    /// All tasks (from `tasks.json`).
    pub tasks: Vec<Task>,
    tasks_path: PathBuf,
    /// Folder of the Markdown task results.
    pub results_dir: PathBuf,
    /// Modification time of `tasks.json` at the last load (None: missing file).
    tasks_mtime: Option<SystemTime>,
    /// Collapsed repos (`project/repo`).
    pub collapsed: HashSet<String>,
    /// Archived tasks are listed (not persisted).
    pub show_archived: bool,
    /// Past, all-done day groups start collapsed; these were expanded by hand.
    day_open: HashSet<String>,
    /// Overrides the local date (tests).
    pub fixed_today: Option<NaiveDate>,
    pub quit: bool,
    /// Set when a tmux session must be entered (outside tmux the main loop handles it).
    pub pending_attach: Option<String>,
    /// Ctrl+E in the task form: main suspends the TUI and calls `external_edit`.
    pub pending_edit: bool,
    /// The bottom view pane (inside tmux), if open.
    viewer: Option<String>,
    last_refresh: Instant,
    /// Git status per project dir / repo path, filled in the background by `refresh`.
    pub git: Arc<Mutex<HashMap<PathBuf, worktree::GitStat>>>,
    git_at: Option<Instant>,
    git_busy: Arc<std::sync::atomic::AtomicBool>,
    started: Instant,
    /// Modification time of `agents.json` at the last load (None: missing file).
    state_mtime: Option<SystemTime>,
    /// mtimes of the config files at the last load; a change (editor saved) reloads on refresh.
    files_stamp: Option<Vec<Option<SystemTime>>>,
}

/// The `H` popup: the live opened sessions (newest first), whether it shows all projects
/// (`Tab` toggles; otherwise only the current tab's project) and the selected row.
pub struct HistoryMenu {
    live: Vec<String>,
    /// Session-name prefix of the current project's agents.
    prefix: String,
    pub all: bool,
    pub sel: usize,
}

impl HistoryMenu {
    /// The rows shown: all live sessions, or only those of the project.
    pub fn shown(&self) -> Vec<String> {
        self.live
            .iter()
            .filter(|s| self.all || s.starts_with(&self.prefix))
            .cloned()
            .collect()
    }
}

/// Path completion dropdown: Tab/↓ and Shift+Tab/↑ move, Enter puts the entry into `text`, Esc closes;
/// any other key closes it and is handled as usual (false).
fn hint_key(hints: &mut Vec<String>, sel: &mut usize, text: &mut String, code: KeyCode) -> bool {
    let n = hints.len();
    match code {
        KeyCode::Tab | KeyCode::Down => *sel = (*sel + 1) % n,
        KeyCode::BackTab | KeyCode::Up => *sel = (*sel + n - 1) % n,
        KeyCode::Enter => {
            let head = text.rfind('/').map_or(0, |i| i + 1);
            text.truncate(head);
            text.push_str(&hints[*sel]);
            hints.clear();
        }
        KeyCode::Esc => hints.clear(),
        _ => {
            hints.clear();
            return false;
        }
    }
    true
}

fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn state_mtime() -> Option<SystemTime> {
    mtime(&config::state_dir().join("agents.json"))
}

/// One line, title cut to ~80 chars.
fn short_title(title: &str) -> String {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() > 80 {
        format!("{}...", title.chars().take(77).collect::<String>())
    } else {
        title
    }
}

/// The line typed into an idle agent's session when a task is assigned to it.
/// `Task #3`, or for a parent `Tasks #2, #3 (subtasks of #1)`.
fn targets_label(parent: u32, ids: &[u32]) -> String {
    if ids == [parent] {
        return format!("Task #{parent}");
    }
    let list: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
    let s = if ids.len() == 1 { "Task" } else { "Tasks" };
    format!("{s} {} (subtasks of #{parent})", list.join(", "))
}

fn wake_line(id: u32, title: &str) -> String {
    format!(
        "AgentHome: task #{id} was assigned to you: {}. Run `agenthome task show {id}` for the details.",
        short_title(title)
    )
}

/// The line typed into an idle agent's session when its task is sent back.
fn rework_line(id: u32, title: &str) -> String {
    format!(
        "AgentHome: task #{id} was sent back for rework: {}. Run `agenthome task show {id}` for the details.",
        short_title(title)
    )
}

/// The line typed into an idle agent's session when its worktree task may be merged.
fn merge_wake_line(id: u32, title: &str) -> String {
    format!(
        "AgentHome: task #{id} was approved for merge: {}. Run `agenthome task show {id}` for the instructions.",
        short_title(title)
    )
}

/// How a task reached a running agent.
enum Delivery {
    /// The line was typed into its idle session.
    Woken,
    /// The agent is busy (state label): the hook delivers it at its next step.
    Pending(&'static str),
}

impl App {
    pub fn new(config_path: PathBuf, prefs: Prefs, warning: Option<String>) -> App {
        let mut app = Self::blank(config_path, prefs, tasks::default_path());
        app.reload();
        app.refresh();
        if let Some(w) = warning {
            app.message = Some((format!("{w} (using default preferences)"), true));
        }
        app
    }

    /// An App with nothing loaded yet (tasks live in `tasks_path`).
    pub(crate) fn blank(config_path: PathBuf, prefs: Prefs, tasks_path: PathBuf) -> App {
        App {
            hits: RefCell::default(),
            prefs,
            settings: None,
            help: false,
            config_menu: None,
            prompt_menu: None,
            history: Vec::new(),
            history_menu: None,
            config_path,
            config: None,
            load_error: None,
            tab: 0,
            project_menu: None,
            project_form: None,
            path_hints: Vec::new(),
            hint_sel: 0,
            selected: 0,
            running: HashSet::new(),
            mem: HashMap::new(),
            message: None,
            confirm_stop: None,
            confirm_fresh: None,
            confirm_forget: None,
            creating: None,
            confirm_delete: None,
            task_form: None,
            day_form: None,
            assigning: None,
            search: ListSearch::default(),
            filter_form: None,
            channel_view: None,
            deps_form: None,
            filter: String::new(),
            confirm_delete_task: None,
            tasks: Vec::new(),
            tasks_path,
            results_dir: tasks::results_dir(),
            tasks_mtime: None,
            collapsed: HashSet::new(),
            show_archived: false,
            day_open: HashSet::new(),
            fixed_today: None,
            quit: false,
            pending_attach: None,
            pending_edit: false,
            viewer: None,
            last_refresh: Instant::now(),
            git: Arc::default(),
            git_at: None,
            git_busy: Arc::default(),
            started: Instant::now(),
            state_mtime: None,
            files_stamp: None,
        }
    }

    /// Visible rows of the selected project's tree (without children of collapsed repos).
    pub fn rows(&self) -> Vec<Node> {
        let mut v = Vec::new();
        let Some(c) = &self.config else { return v };
        let pi = self.tab;
        let Some(p) = c.projects.get(pi) else {
            return v;
        };
        v.push(Node::Project(pi));
        for (ai, a) in p.agents.iter().enumerate() {
            v.push(Node::ProjectAgent(pi, ai));
            v.extend(
                launch::extra_instances(c, a, &self.running)
                    .into_iter()
                    .map(|n| Node::ProjectInstance(pi, ai, n)),
            );
        }
        v.push(Node::ReposHeader(pi));
        for (ri, r) in p.repos.iter().enumerate() {
            v.push(Node::Repo(pi, ri));
            if self.collapsed.contains(&r.id) {
                continue;
            }
            for (ai, a) in r.agents.iter().enumerate() {
                v.push(Node::Agent(pi, ri, ai));
                v.extend(
                    launch::extra_instances(c, a, &self.running)
                        .into_iter()
                        .map(|n| Node::Instance(pi, ri, ai, n)),
                );
            }
        }
        v.push(Node::TasksHeader(pi));
        for (g, members) in self.day_groups(&p.name) {
            v.push(Node::DayGroup(pi, g));
            if self.day_collapsed(&p.name, g, &members) {
                continue;
            }
            let filter = self.parsed_filter();
            for t in members {
                v.push(Node::Task(pi, t.id));
                if !self.collapsed.contains(&task_key(t.id)) {
                    v.extend(
                        filter
                            .visible_children(&self.tasks, t)
                            .into_iter()
                            .map(|c| Node::Task(pi, c.id)),
                    );
                }
            }
        }
        v
    }

    /// Today (local date, unless fixed for tests).
    pub fn today(&self) -> NaiveDate {
        self.fixed_today.unwrap_or_else(tasks::today)
    }

    fn parsed_filter(&self) -> tasks::Filter {
        tasks::parse_filter(&self.filter).unwrap_or_default()
    }

    /// The visible (non-empty) day groups of the project's top-level tasks (filter applied).
    fn day_groups(&self, project: &str) -> Vec<(DayGroup, Vec<&Task>)> {
        let filter = self.parsed_filter();
        let tops = tasks::top_level(&self.tasks, project)
            .into_iter()
            .filter(|t| self.show_archived || !t.archived)
            .filter(|t| filter.shows(&self.tasks, t))
            .collect();
        tasks::group_tasks(&self.tasks, tops, self.today())
    }

    fn day_collapsed(&self, project: &str, g: DayGroup, members: &[&Task]) -> bool {
        let key = day_key(project, g);
        self.collapsed.contains(&key)
            || (!self.day_open.contains(&key)
                && tasks::default_collapsed(&self.tasks, g, members, self.today()))
    }

    /// (collapsed, number of non-archived tasks) of a day group row.
    pub fn day_group_view(&self, pi: usize, g: DayGroup) -> (bool, usize) {
        let Some(p) = self.project_name(pi) else {
            return (false, 0);
        };
        self.day_groups(&p)
            .iter()
            .find(|(k, _)| *k == g)
            .map_or((false, 0), |(_, m)| {
                (
                    self.day_collapsed(&p, g, m),
                    m.iter().filter(|t| !t.archived).count(),
                )
            })
    }

    /// ` ⏱ 1h20m`: the active time of the group's non-archived tasks (empty when 0).
    pub fn day_group_badge(&self, pi: usize, g: DayGroup) -> String {
        let Some(p) = self.project_name(pi) else {
            return String::new();
        };
        let now = tasks::now();
        let secs = self
            .day_groups(&p)
            .iter()
            .filter(|(k, _)| *k == g)
            .flat_map(|(_, m)| m.iter().filter(|t| !t.archived))
            .map(|t| tasks::time_totals(&self.tasks, t.id, now).active)
            .sum();
        tasks::clock_badge(secs)
    }

    fn set_day_collapsed(&mut self, project: &str, g: DayGroup, collapse: bool) {
        let key = day_key(project, g);
        if collapse {
            self.day_open.remove(&key);
            self.collapsed.insert(key);
        } else {
            self.collapsed.remove(&key);
            self.day_open.insert(key);
        }
    }

    fn project_name(&self, pi: usize) -> Option<String> {
        Some(self.config.as_ref()?.projects.get(pi)?.name.clone())
    }

    /// Expands the day group of a task (so that its row is visible).
    fn reveal_task(&mut self, id: u32) {
        let Some(t) = tasks::get(&self.tasks, id) else {
            return;
        };
        let top = t
            .parent
            .and_then(|p| tasks::get(&self.tasks, p))
            .unwrap_or(t);
        let g = tasks::group_key(&self.tasks, top, self.today());
        let project = top.project.clone();
        self.set_day_collapsed(&project, g, false);
    }

    pub fn selected_node(&self) -> Option<Node> {
        self.rows().get(self.selected).copied()
    }

    /// The selected agent and instance (the agent's row is instance 1).
    pub fn selected_instance(&self) -> Option<(&Agent, u32)> {
        let c = self.config.as_ref()?;
        Self::node_instance(c, self.selected_node()?)
    }

    /// The agent and instance of an agent/instance row (of either level).
    fn node_instance(c: &Config, node: Node) -> Option<(&Agent, u32)> {
        match node {
            Node::ProjectAgent(pi, ai) => Some((&c.projects[pi].agents[ai], 1)),
            Node::ProjectInstance(pi, ai, n) => Some((&c.projects[pi].agents[ai], n)),
            Node::Agent(pi, ri, ai) => Some((&c.projects[pi].repos[ri].agents[ai], 1)),
            Node::Instance(pi, ri, ai, n) => Some((&c.projects[pi].repos[ri].agents[ai], n)),
            Node::Project(_)
            | Node::ReposHeader(_)
            | Node::Repo(..)
            | Node::TasksHeader(_)
            | Node::DayGroup(..)
            | Node::Task(..) => None,
        }
    }

    /// The collapse key (for a repo row).
    fn group_key(&self, n: Node) -> Option<String> {
        let c = self.config.as_ref()?;
        match n {
            Node::Repo(pi, ri) => Some(c.projects[pi].repos[ri].id.clone()),
            Node::Task(_, id) => tasks::get(&self.tasks, id)
                .filter(|t| t.parent.is_none() && !tasks::children(&self.tasks, id).is_empty())
                .map(|_| task_key(id)),
            _ => None,
        }
    }

    /// Keeps `selected` in range and off non-selectable rows.
    fn clamp_selected(&mut self) {
        let rows = self.rows();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        if rows.get(self.selected).is_some_and(|n| !n.selectable()) {
            self.selected = next_selectable(&rows, self.selected, 1);
        }
    }

    fn select(&mut self, n: Node) {
        if let Some(i) = self.rows().iter().position(|&r| r == n) {
            self.selected = i;
        }
    }

    // ponytail: reads the status file on every draw; with many agents it could be cached in refresh().
    pub fn state(&self, agent: &Agent, n: u32) -> launch::State {
        match &self.config {
            Some(c) => launch::State::of(c, agent, n, &self.running),
            None => launch::State::Stopped,
        }
    }

    /// Memory (RSS, KiB) of the instance's tmux session; `None` if not running.
    pub fn mem(&self, agent: &Agent, n: u32) -> Option<u64> {
        let s = self.config.as_ref()?.instance_session(agent, n);
        self.mem.get(&s).copied()
    }

    /// State of all instances of the agent (1st + additional).
    pub fn states(&self, agent: &Agent) -> Vec<launch::State> {
        let extra = match &self.config {
            Some(c) => launch::extra_instances(c, agent, &self.running),
            None => Vec::new(),
        };
        std::iter::once(1)
            .chain(extra)
            .map(|n| self.state(agent, n))
            .collect()
    }

    fn is_running(&self, agent: &Agent, n: u32) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| self.running.contains(&c.instance_session(agent, n)))
    }

    /// Config files the `C` menu offers: (label, path) of projects.toml, agents.toml, prompts.toml, each project.toml.
    pub fn config_files(&self) -> Vec<(String, PathBuf)> {
        let mut v = vec![
            ("projects".to_string(), self.config_path.clone()),
            ("types".to_string(), types_path(&self.config_path)),
            ("prompts".to_string(), prompts_path(&self.config_path)),
        ];
        let projects = self.config.iter().flat_map(|c| &c.projects);
        v.extend(projects.map(|p| (p.name.clone(), p.file.clone())));
        v
    }

    fn files_stamp_now(&self) -> Vec<Option<SystemTime>> {
        self.config_files().iter().map(|(_, f)| mtime(f)).collect()
    }

    pub fn reload(&mut self) {
        // Read before loading: a write in between triggers one more reload instead of being missed.
        self.state_mtime = state_mtime();
        self.files_stamp = None;
        match Config::load(&self.config_path) {
            Ok(mut c) => {
                let warn = self.prefs.apply(&mut c);
                let bad = c.projects.iter().filter(|p| p.error.is_some()).count()
                    + c.projects
                        .iter()
                        .flat_map(|p| &p.repos)
                        .filter(|r| r.error.is_some())
                        .count()
                    + c.agents().filter(|a| !a.is_valid()).count();
                self.message = Some(if bad > 0 {
                    (
                        format!("Config loaded, {bad} invalid item(s) (see details)"),
                        true,
                    )
                } else {
                    (
                        format!("Config loaded: {} agent(s)", c.agents().count()),
                        false,
                    )
                });
                if let Some(w) = warn {
                    self.message = Some((w.into(), true));
                }
                self.config = Some(c);
                self.load_error = None;
            }
            Err(e) => {
                self.config = None;
                self.load_error = Some(format!("{e:#}"));
            }
        }
        self.files_stamp = Some(self.files_stamp_now());
        let np = self.config.as_ref().map_or(0, |c| c.projects.len());
        self.tab = self.tab.min(np.saturating_sub(1));
        self.load_tasks();
        self.clamp_selected();
    }

    /// Re-reads `tasks.json`. On an error the previous tasks stay and the status line says why.
    fn load_tasks(&mut self) {
        // Read before loading: a write in between triggers one more reload instead of being missed.
        self.tasks_mtime = mtime(&self.tasks_path);
        match tasks::load(&self.tasks_path) {
            Ok(t) => self.tasks = t,
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// Applies `f` to the freshly loaded tasks and saves them (so outside changes are not lost),
    /// then reloads. Nothing is written if `f` fails.
    fn change_tasks<T>(&mut self, f: impl FnOnce(&mut Vec<Task>) -> Result<T>) -> Result<T> {
        let mut t = tasks::load(&self.tasks_path)?;
        let r = f(&mut t)?;
        tasks::save(&self.tasks_path, &t)?;
        self.load_tasks();
        Ok(r)
    }

    /// How sessions are opened inside tmux (default: popup).
    pub fn open_mode(&self) -> OpenMode {
        self.prefs.open_mode.unwrap_or_default()
    }

    /// Opens the session according to the open mode. `focus`: focus moves there (pane mode).
    /// A popup blocks until it is closed.
    pub fn show(&mut self, session: &str, focus: bool) -> Result<()> {
        let mode = self.open_mode();
        if !mode.is_split() {
            let own = tmux::own_pane().ok_or_else(|| anyhow!("TMUX_PANE not set"))?;
            if let Some(m) = tmux::open_session(mode, &own, session, session)? {
                self.info(m);
            }
            return Ok(());
        }
        let viewer = match self.viewer.take().filter(|p| tmux::pane_alive(p)) {
            Some(p) => {
                tmux::viewer_switch(&p, session)?;
                p
            }
            None => {
                let own = tmux::own_pane().ok_or_else(|| anyhow!("TMUX_PANE not set"))?;
                tmux::open_viewer(&own, session, mode == OpenMode::Side)?
            }
        };
        if focus {
            tmux::select_pane(&viewer)?;
        }
        self.viewer = Some(viewer);
        Ok(())
    }

    /// If the bottom view is open, switches to the selected running agent (without focus).
    fn follow(&mut self) {
        if self.viewer.is_none() || !self.open_mode().is_split() {
            return;
        }
        let Some(s) = self
            .selected_instance()
            .filter(|&(a, n)| self.is_running(a, n))
            .and_then(|(a, n)| Some(self.config.as_ref()?.instance_session(a, n)))
        else {
            return;
        };
        if let Err(e) = self.show(&s, false) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// `p` on an agent row: the predefined prompts popup (prompts.toml).
    /// The `/pattern▏` line shown in the help line of a list popup while typing a search.
    pub fn search_line(&self) -> Option<String> {
        self.search
            .typing
            .then(|| format!("/{}▏", self.search.query))
    }

    /// Remembers a session the user opened, for the `H` popup.
    pub fn remember_opened(&mut self, session: &str) {
        self.history.retain(|s| s != session);
        self.history.push(session.to_string());
    }

    /// The most recently opened still-running session of project `pi`.
    fn last_window(&self, pi: usize) -> Option<String> {
        let c = self.config.as_ref()?;
        let prefix = format!("{}-{}-", c.settings.tmux_prefix, c.projects.get(pi)?.name);
        let live = tmux::sessions();
        let found = self
            .history
            .iter()
            .rev()
            .find(|s| s.starts_with(&prefix) && live.contains(*s));
        found.cloned()
    }

    /// `H`: the sessions opened before that are still running, newest first.
    fn open_history(&mut self) {
        let live = tmux::sessions();
        let live: Vec<String> = self
            .history
            .iter()
            .rev()
            .filter(|s| live.contains(*s))
            .cloned()
            .collect();
        if live.is_empty() {
            return self.info("No opened windows yet");
        }
        let Some((cfg, p)) = self
            .config
            .as_ref()
            .and_then(|c| Some((c, c.projects.get(self.tab)?)))
        else {
            return self.info("No project yet: P, then a");
        };
        let prefix = format!("{}-{}-", cfg.settings.tmux_prefix, p.name);
        let mut m = HistoryMenu {
            live,
            prefix,
            all: false,
            sel: 0,
        };
        m.all = m.shown().is_empty(); // nothing of this project: start with all
        self.history_menu = Some(m);
    }

    fn on_history_key(&mut self, mut m: HistoryMenu, k: KeyEvent) {
        let list = m.shown();
        let n = list.len();
        if n > 0 && self.search.key(&list, &mut m.sel, k.code) {
            self.history_menu = Some(m);
            return;
        }
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Tab => {
                m.all = !m.all;
                m.sel = 0;
            }
            KeyCode::Char('j') | KeyCode::Down if n > 0 => m.sel = (m.sel + 1) % n,
            KeyCode::Char('k') | KeyCode::Up if n > 0 => m.sel = (m.sel + n - 1) % n,
            KeyCode::Enter if n > 0 => {
                self.pending_attach = Some(list[m.sel].clone());
                return;
            }
            _ => {}
        }
        self.history_menu = Some(m);
    }

    fn open_prompts(&mut self) {
        match config::load_prompts(&prompts_path(&self.config_path)) {
            Ok(p) if p.is_empty() => {
                self.info("No prompts: add [[prompt]] name/text in prompts.toml (C)")
            }
            Ok(p) => self.prompt_menu = Some((p, 0)),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// True while the bottom agent pane is open; the UI shrinks to give it room.
    pub fn viewer_open(&self) -> bool {
        self.viewer.is_some()
    }

    /// Auto-stop (settings): stops running instances idle for longer than the limit, unless
    /// someone is attached. The next tag or task starts them again with the saved session.
    // ponytail: runs only while the TUI is open; move to a daemon if the TUI isn't always up.
    fn stop_idle(&mut self) {
        if !self.prefs.idle_stop {
            return;
        }
        let Some(cfg) = &self.config else { return };
        let limit = Duration::from_secs(u64::from(self.prefs.idle_minutes()) * 60);
        let mut stopped = Vec::new();
        for a in cfg.agents() {
            let extra = launch::extra_instances(cfg, a, &self.running);
            for n in std::iter::once(1).chain(extra) {
                let session = cfg.instance_session(a, n);
                if !self.running.contains(&session) {
                    continue;
                }
                let st = launch::State::of(cfg, a, n, &self.running);
                if launch::idle_expired(st, mtime(&launch::status_file(a, n)), limit)
                    && !tmux::is_attached(&session)
                    && launch::stop(cfg, a, n).is_ok()
                {
                    self.running.remove(&session);
                    stopped.push(a.instance_id(n));
                }
            }
        }
        if !stopped.is_empty() {
            self.info(format!("Stopped idle: {}", stopped.join(", ")));
        }
    }

    /// RAM guard (settings): above the threshold, stops the waiting (idle/done), unattached
    /// instance that has waited longest. One per refresh, so the freed memory shows before the next.
    fn stop_for_memory(&mut self) {
        if !self.prefs.mem_stop {
            return;
        }
        let Some(used) = tmux::ram_used_percent() else {
            return;
        };
        if used < self.prefs.mem_percent() {
            return;
        }
        let Some(cfg) = &self.config else { return };
        let oldest = cfg
            .agents()
            .flat_map(|a| {
                let extra = launch::extra_instances(cfg, a, &self.running);
                std::iter::once(1).chain(extra).map(move |n| (a, n))
            })
            .filter(|&(a, n)| {
                self.running.contains(&cfg.instance_session(a, n))
                    && launch::State::of(cfg, a, n, &self.running).should_wake()
            })
            .map(|(a, n)| (mtime(&launch::status_file(a, n)), a, n))
            .filter(|(_, a, n)| !tmux::is_attached(&cfg.instance_session(a, *n)))
            .min_by_key(|(t, _, _)| *t);
        let Some((_, a, n)) = oldest else { return };
        if launch::stop(cfg, a, n).is_ok() {
            let (session, id) = (cfg.instance_session(a, n), a.instance_id(n));
            self.running.remove(&session);
            self.info(format!("RAM {used}%: stopped {id}"));
        }
    }

    pub fn refresh(&mut self) {
        // agents.json changed outside (CLI, MCP): reload quietly, keeping tab and selection valid.
        if state_mtime() != self.state_mtime {
            let prev = self.message.take();
            self.reload();
            self.message = match &self.load_error {
                None => Some(("agents.json changed, reloaded".into(), false)),
                Some(_) => prev,
            };
        }
        // A config file was saved (e.g. from the `C` menu's editor): reload, GUI or terminal editor alike.
        if self
            .files_stamp
            .as_ref()
            .is_some_and(|s| *s != self.files_stamp_now())
        {
            self.reload();
            self.info("Config file changed, reloaded");
        }
        if let Some(c) = &mut self.channel_view {
            c.reload();
        }
        if mtime(&self.tasks_path) != self.tasks_mtime {
            self.load_tasks();
            if !self.message.as_ref().is_some_and(|m| m.1) {
                self.info("tasks.json changed, reloaded");
            }
        }
        self.running = tmux::sessions();
        self.mem = tmux::session_mem();
        launch::clear_interrupts();
        self.stop_idle();
        self.stop_for_memory();
        self.refresh_git();
        self.last_refresh = Instant::now();
        // The bottom pane may have been closed (e.g. the agent stopped); forget it.
        if self.viewer.as_ref().is_some_and(|p| !tmux::pane_alive(p)) {
            self.viewer = None;
        }
        // After an instance row disappears, the selection must not point past the end of the list.
        self.clamp_selected();
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }

    /// Selects the row of the agent with this id (if visible).
    fn select_id(&mut self, id: &str) {
        if let Some(i) = self
            .rows()
            .iter()
            .position(|&r| self.node_instance_id(r).as_deref() == Some(id))
        {
            self.selected = i;
        }
    }

    /// Editor for the selected project or repo (global editor setting).
    /// `G` on a repo: lazygit in its directory; on the `Project agents` header or a project agent:
    /// in the project agents' working directory (opt-in setting), opened by the open mode.
    fn open_lazygit(&mut self) {
        let Some(c) = &self.config else { return };
        let (dir, id) = match self.selected_node() {
            Some(Node::Repo(pi, ri)) => {
                let r = &c.projects[pi].repos[ri];
                (r.path.clone(), r.id.clone())
            }
            Some(Node::Project(pi) | Node::ProjectAgent(pi, _) | Node::ProjectInstance(pi, ..)) => {
                let p = &c.projects[pi];
                (p.dir.clone(), p.name.clone())
            }
            _ => return,
        };
        if !self.prefs.lazygit {
            self.info("Lazygit integration is off: enable it in the settings (S)");
            return;
        }
        match editor::open_lazygit(c, &dir, &id) {
            Ok(s) => {
                self.pending_attach = Some(s);
                self.refresh();
            }
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    fn open_editor(&mut self) {
        let r = match (&self.config, self.selected_node()) {
            (Some(c), Some(Node::Repo(pi, ri))) => editor::open_repo(c, &c.projects[pi].repos[ri]),
            (Some(c), Some(Node::Project(pi))) => editor::open_project(c, &c.projects[pi]),
            _ => return,
        };
        match r {
            Ok(Some(s)) => {
                self.pending_attach = Some(s);
                self.refresh();
            }
            Ok(None) => self.info("Editor started"),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    fn on_create_key(&mut self, mut c: Create, k: KeyEvent) {
        let len = c.types.len();
        match (c.step, k.code) {
            (_, KeyCode::Esc) => return,
            (_, KeyCode::Tab | KeyCode::BackTab) => {
                let fwd = k.code == KeyCode::Tab;
                c.step = match (c.step, fwd) {
                    (Step::Type, true) | (Step::Prompt, false) => Step::Name,
                    (Step::Name, true) | (Step::Type, false) => Step::Prompt,
                    (Step::Prompt, true) | (Step::Name, false) => Step::Type,
                };
                if c.step == Step::Name && c.name.is_empty() {
                    c.name = c.types[c.sel].clone();
                }
            }
            (Step::Type, KeyCode::Char('j') | KeyCode::Down) => c.sel = (c.sel + 1) % len,
            (Step::Type, KeyCode::Char('k') | KeyCode::Up) => c.sel = (c.sel + len - 1) % len,
            (Step::Type, KeyCode::Enter) => {
                c.name = c.types[c.sel].clone();
                c.step = Step::Name;
            }
            (Step::Name, KeyCode::Enter) => c.step = Step::Prompt,
            (Step::Name, KeyCode::Char(ch)) => c.name.push(ch),
            (Step::Name, KeyCode::Backspace) => {
                c.name.pop();
            }
            (Step::Prompt, KeyCode::Char(ch)) => c.prompt.push(ch),
            (Step::Prompt, KeyCode::Backspace) => {
                c.prompt.pop();
            }
            (Step::Prompt, KeyCode::Enter) => {
                let r = match &self.config {
                    Some(cfg) => cfg.add_agent(
                        &c.scope,
                        &c.types[c.sel],
                        Some(c.name.trim()),
                        Some(&c.prompt),
                    ),
                    None => Err(anyhow!("no config loaded")),
                };
                match r {
                    Ok(id) => {
                        self.reload();
                        self.refresh();
                        self.select_id(&id);
                        // After creation it starts and opens immediately (like Enter).
                        let r = self.with_instance(&id, |cfg, a, n| {
                            launch::start(cfg, a, n)?;
                            Ok(cfg.instance_session(a, n))
                        });
                        match r {
                            Ok(s) => {
                                self.info(format!("'{id}' created and started"));
                                self.pending_attach = Some(s);
                                self.refresh();
                            }
                            Err(e) => {
                                self.message = Some((
                                    format!("'{id}' created, but failed to start: {e:#}"),
                                    true,
                                ))
                            }
                        }
                    }
                    Err(e) => {
                        // The popup stays open (stepping back to the name) so it can be fixed.
                        self.message = Some((format!("{e:#}"), true));
                        c.step = Step::Name;
                        self.creating = Some(c);
                    }
                }
                return;
            }
            _ => {}
        }
        self.creating = Some(c);
    }

    /// `A` on the Tasks header: archive all done tasks of the project; on a task: archive it
    /// (or restore it if archived).
    fn archive_key(&mut self, node: Option<Node>) {
        let r = match node {
            Some(Node::TasksHeader(pi)) => {
                let Some(name) = self.config.as_ref().map(|c| c.projects[pi].name.clone()) else {
                    return;
                };
                self.change_tasks(|t| Ok(tasks::archive_done(t, &name)))
                    .map(|n| match n {
                        0 => "No done tasks to archive".to_string(),
                        n => format!("Archived {n} task(s)"),
                    })
            }
            Some(Node::Task(_, id)) => {
                let Some(archived) = tasks::get(&self.tasks, id).map(|t| t.archived) else {
                    return;
                };
                self.change_tasks(|t| match archived {
                    true => tasks::unarchive(t, id),
                    false => tasks::archive(t, id),
                })
                .map(|()| match archived {
                    true => format!("Task #{id} unarchived"),
                    false => format!("Task #{id} archived"),
                })
            }
            _ => return,
        };
        match r {
            Ok(m) => self.info(m),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
        self.clamp_selected();
    }

    /// `a` on the Tasks header (new top-level task) or a task (new subtask / sibling subtask).
    fn new_task(&mut self, node: Option<Node>) {
        let Some(p) = self
            .config
            .as_ref()
            .and_then(|c| c.projects.get(self.tab))
            .map(|p| p.name.clone())
        else {
            return;
        };
        let parent = match node {
            Some(Node::Task(_, id)) => tasks::get(&self.tasks, id).map(|t| t.parent.unwrap_or(id)),
            _ => None,
        };
        // New top-level task: today, or the day of the group it is created on (no date: none).
        let day = match node {
            Some(Node::DayGroup(_, DayGroup::Day(d))) => Some(d),
            Some(Node::DayGroup(_, DayGroup::NoDate)) => None,
            _ => Some(self.today()),
        };
        self.task_form = Some(TaskForm {
            project: p,
            parent,
            edit: None,
            field: TaskField::Title,
            title: String::new(),
            description: String::new(),
            day,
            worktree: false,
        });
    }

    /// Enter on a task: edit title and description.
    fn edit_task(&mut self, pi: usize, id: u32) {
        let (Some(t), Some(p)) = (
            tasks::get(&self.tasks, id),
            self.config.as_ref().and_then(|c| c.projects.get(pi)),
        ) else {
            return;
        };
        self.task_form = Some(TaskForm {
            project: p.name.clone(),
            parent: t.parent,
            edit: Some(id),
            field: TaskField::Title,
            title: t.title.clone(),
            description: t.description.clone(),
            day: t.day,
            worktree: t.worktree,
        });
    }

    fn on_task_form_key(&mut self, mut f: TaskForm, k: KeyEvent) {
        let mut none = String::new();
        let text = match f.field {
            TaskField::Title => &mut f.title,
            TaskField::Description => &mut f.description,
            TaskField::Worktree => &mut none,
        };
        match (f.field, k.code) {
            (_, KeyCode::Esc) => return,
            (_, KeyCode::Tab) => {
                f.field = match f.field {
                    TaskField::Title => TaskField::Description,
                    TaskField::Description => TaskField::Worktree,
                    TaskField::Worktree => TaskField::Title,
                }
            }
            (_, KeyCode::BackTab) => {
                f.field = match f.field {
                    TaskField::Title => TaskField::Worktree,
                    TaskField::Description => TaskField::Title,
                    TaskField::Worktree => TaskField::Description,
                }
            }
            (TaskField::Worktree, KeyCode::Char(' ')) => f.worktree = !f.worktree,
            (TaskField::Worktree, KeyCode::Char(_)) => {}
            (TaskField::Description, KeyCode::Char('e'))
                if k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.pending_edit = true;
            }
            (_, KeyCode::Char(ch)) if !k.modifiers.contains(KeyModifiers::CONTROL) => text.push(ch),
            (_, KeyCode::Backspace) => {
                text.pop();
            }
            (TaskField::Title, KeyCode::Enter) => {
                if f.title.trim().is_empty() {
                    self.message = Some(("The task title must not be empty".into(), true));
                } else {
                    f.field = TaskField::Description;
                }
            }
            (TaskField::Description | TaskField::Worktree, KeyCode::Enter) => {
                let r = match f.edit {
                    Some(id) => self.change_tasks(|t| {
                        tasks::edit(t, id, &f.title, &f.description)?;
                        tasks::set_worktree(t, id, f.worktree).map(|_| id)
                    }),
                    None => self.change_tasks(|t| {
                        let id = tasks::add_planned(
                            t,
                            &f.project,
                            &f.title,
                            &f.description,
                            f.parent,
                            f.day,
                            Priority::None,
                        )?;
                        tasks::set_worktree(t, id, f.worktree).map(|_| id)
                    }),
                };
                match r {
                    Ok(id) => {
                        if let Some(pid) = f.parent {
                            self.collapsed.remove(&task_key(pid));
                        }
                        self.reveal_task(id);
                        self.select(Node::Task(self.tab, id));
                        let verb = if f.edit.is_some() {
                            "updated"
                        } else {
                            "created"
                        };
                        self.info(format!("Task #{id} {verb}"));
                        if f.edit.is_none() {
                            self.open_assign(id, true);
                        }
                    }
                    Err(e) => {
                        self.message = Some((format!("{e:#}"), true));
                        self.task_form = Some(f);
                    }
                }
                return;
            }
            _ => {}
        }
        self.task_form = Some(f);
    }

    /// Edits the open task form's description in `$VISUAL`/`$EDITOR` (blocking; the caller has
    /// suspended the TUI).
    pub fn external_edit(&mut self) {
        let Some(f) = self.task_form.as_mut() else {
            return;
        };
        let file = std::env::temp_dir().join(format!("agenthome-desc-{}.md", std::process::id()));
        let r = (|| -> Result<String> {
            std::fs::write(&file, &f.description)?;
            let ed = ["VISUAL", "EDITOR"]
                .iter()
                .find_map(|v| std::env::var(v).ok().filter(|e| !e.trim().is_empty()))
                .unwrap_or_else(|| "vi".into());
            let mut w = ed.split_whitespace();
            let st = std::process::Command::new(w.next().unwrap_or("vi"))
                .args(w)
                .arg(&file)
                .status()?;
            if !st.success() {
                return Err(anyhow!("the editor exited with {st}"));
            }
            Ok(std::fs::read_to_string(&file)?)
        })();
        let _ = std::fs::remove_file(&file);
        match r {
            Ok(t) => f.description = t.trim_end().to_string(),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// `t` / `m` / `>` / `<` / `p` on a task: plans the top-level task (day, priority).
    fn plan_key(&mut self, node: Option<Node>, key: char) {
        let Some(Node::Task(pi, id)) = node else {
            self.message = Some(("Select a task".into(), true));
            return;
        };
        let Some(t) = tasks::get(&self.tasks, id) else {
            return;
        };
        if t.parent.is_some() {
            self.message = Some((
                "Subtasks follow their parent: use the parent task".into(),
                true,
            ));
            return;
        }
        let today = self.today();
        let r = match key {
            'm' => {
                self.day_form = Some(DayForm {
                    task: id,
                    input: t
                        .day
                        .map_or("none".into(), |d| d.format("%Y-%m-%d").to_string()),
                    fresh: true,
                });
                return;
            }
            't' => self.change_tasks(|v| tasks::set_day(v, id, Some(today))),
            '>' | '<' => {
                let delta = if key == '>' { 1 } else { -1 };
                self.change_tasks(|v| tasks::shift_day(v, id, delta, today))
            }
            _ => self
                .change_tasks(|v| tasks::cycle_priority(v, id))
                .map(|p| self.info(format!("Task #{id} priority: {}", p.label()))),
        };
        match r {
            Ok(()) => {
                if key != 'p' {
                    self.info(self.day_message(id));
                }
                self.follow_task(pi, id);
            }
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// "Task #3 moved to Tomorrow · 2026-12-06".
    fn day_message(&self, id: u32) -> String {
        let day = tasks::get(&self.tasks, id).and_then(|t| t.day);
        let label = match day {
            Some(d) => DayGroup::Day(d).label(self.today()),
            None => "No date".into(),
        };
        format!("Task #{id} moved to {label}")
    }

    /// After a change: the group may differ, so reveal the task and select it again.
    fn follow_task(&mut self, pi: usize, id: u32) {
        self.reveal_task(id);
        self.select(Node::Task(pi, id));
        self.clamp_selected();
    }

    fn on_day_form_key(&mut self, mut f: DayForm, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Char(ch) => {
                if f.fresh {
                    f.input.clear();
                    f.fresh = false;
                }
                f.input.push(ch);
            }
            KeyCode::Backspace => {
                f.fresh = false;
                f.input.pop();
            }
            KeyCode::Enter => {
                let id = f.task;
                let today = self.today();
                let r = tasks::parse_day(&f.input, today)
                    .and_then(|day| self.change_tasks(|v| tasks::set_day(v, id, day)));
                match r {
                    Ok(()) => {
                        self.info(self.day_message(id));
                        self.follow_task(self.tab, id);
                    }
                    Err(e) => {
                        self.message = Some((format!("{e:#}"), true));
                        self.day_form = Some(f);
                    }
                }
                return;
            }
            _ => {}
        }
        self.day_form = Some(f);
    }

    /// `/`: opens the filter popup (prefilled with the current filter).
    /// The channel of the selected row: a task's, a repo's (repo, its agents), else the project's.
    fn selected_channel(&self) -> Option<String> {
        let c = self.config.as_ref()?;
        let repo = |pi: usize, ri: usize| c.projects.get(pi)?.repos.get(ri).map(|r| r.id.clone());
        let project = |pi: usize| c.projects.get(pi).map(|p| p.name.clone());
        match self.selected_node()? {
            Node::Task(_, id) => {
                let top = tasks::get(&self.tasks, id)
                    .and_then(|t| t.parent)
                    .unwrap_or(id);
                Some(format!("task-{top}"))
            }
            Node::Repo(pi, ri) | Node::Agent(pi, ri, _) | Node::Instance(pi, ri, _, _) => {
                repo(pi, ri)
            }
            Node::Project(pi)
            | Node::ReposHeader(pi)
            | Node::ProjectAgent(pi, _)
            | Node::ProjectInstance(pi, _, _)
            | Node::TasksHeader(pi)
            | Node::DayGroup(pi, _) => project(pi),
        }
    }

    fn open_channel(&mut self) {
        let Some(channel) = self.selected_channel() else {
            return self.info("No channel here: select a project, repo, agent or task");
        };
        self.channel_view = Some(ChannelView::new(channel));
    }

    fn on_channel_key(&mut self, mut c: ChannelView, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => return,
            // Switch between the selected row's channel and the global one.
            KeyCode::Tab => {
                let to = if c.channel == crate::channel::GLOBAL {
                    self.selected_channel()
                } else {
                    Some(crate::channel::GLOBAL.to_string())
                };
                if let Some(to) = to {
                    c = ChannelView::new(to);
                }
            }
            KeyCode::Char(ch) => c.input.push(ch),
            KeyCode::Backspace => {
                c.input.pop();
            }
            KeyCode::PageUp | KeyCode::Up => c.scroll = c.scroll.saturating_add(5),
            KeyCode::PageDown | KeyCode::Down => c.scroll = c.scroll.saturating_sub(5),
            KeyCode::Enter if !c.input.trim().is_empty() => {
                let res = match &self.config {
                    Some(cfg) => {
                        crate::channel::post(cfg, &c.channel, crate::channel::USER, &c.input)
                    }
                    None => Err(anyhow!("no config loaded")),
                };
                match res {
                    Ok(s) => {
                        c.input.clear();
                        c.scroll = 0;
                        c.reload();
                        self.info(s);
                        self.refresh(); // a tagged agent may have been started
                    }
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
        self.channel_view = Some(c);
    }

    fn open_filter(&mut self) {
        self.filter_form = Some(FilterForm {
            input: self.filter.clone(),
        });
    }

    fn on_filter_key(&mut self, mut f: FilterForm, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Char(ch) => f.input.push(ch),
            KeyCode::Backspace => {
                f.input.pop();
            }
            KeyCode::Enter => {
                let text = f.input.split_whitespace().collect::<Vec<_>>().join(" ");
                if let Err(e) = tasks::parse_filter(&text) {
                    self.message = Some((format!("{e:#}"), true));
                    self.filter_form = Some(f);
                    return;
                }
                let node = self.selected_node();
                self.filter = text;
                if self.filter.is_empty() {
                    self.info("Filter cleared");
                } else {
                    self.info(format!("Filter: {}", self.filter));
                }
                self.keep_selection(node);
                return;
            }
            _ => {}
        }
        self.filter_form = Some(f);
    }

    /// After the visible rows changed: select `node` again if it is still there, else the Tasks header.
    fn keep_selection(&mut self, node: Option<Node>) {
        match node.filter(|n| self.rows().contains(n)) {
            Some(n) => self.select(n),
            None => self.select(Node::TasksHeader(self.tab)),
        }
        self.clamp_selected();
    }

    /// `D` on a task: opens the dependencies popup.
    fn open_deps(&mut self, node: Option<Node>) {
        let Some(Node::Task(_, id)) = node else {
            self.message = Some(("Select a task".into(), true));
            return;
        };
        let Some(t) = tasks::get(&self.tasks, id) else {
            return;
        };
        if t.parent.is_some() {
            self.message = Some((
                "Subtasks cannot have dependencies: use the parent task".into(),
                true,
            ));
            return;
        }
        let items: Vec<u32> = tasks::top_level(&self.tasks, &t.project)
            .into_iter()
            .filter(|o| o.id != id && !o.archived)
            .map(|o| o.id)
            .collect();
        if items.is_empty() {
            self.message = Some(("There are no other tasks in this project".into(), true));
            return;
        }
        self.deps_form = Some(DepsForm {
            task: id,
            checked: t.blocked_by.iter().copied().collect(),
            keep: t
                .blocked_by
                .iter()
                .copied()
                .filter(|d| !items.contains(d))
                .collect(),
            items,
            sel: 0,
        });
    }

    fn on_deps_key(&mut self, mut f: DepsForm, k: KeyEvent) {
        let n = f.items.len();
        let labels: Vec<String> = f
            .items
            .iter()
            .map(|&id| {
                let title = tasks::get(&self.tasks, id).map_or("", |t| t.title.as_str());
                format!("#{id} {title}")
            })
            .collect();
        if self.search.key(&labels, &mut f.sel, k.code) {
            self.deps_form = Some(f);
            return;
        }
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Char('j') | KeyCode::Down => f.sel = (f.sel + 1) % n,
            KeyCode::Char('k') | KeyCode::Up => f.sel = (f.sel + n - 1) % n,
            KeyCode::Char(' ') => {
                let id = f.items[f.sel];
                if !f.checked.remove(&id) {
                    f.checked.insert(id);
                }
            }
            KeyCode::Enter => {
                let deps: Vec<u32> = f
                    .items
                    .iter()
                    .copied()
                    .filter(|d| f.checked.contains(d))
                    .chain(f.keep.iter().copied())
                    .collect();
                let id = f.task;
                match self.change_tasks(|t| tasks::set_blocked_by(t, id, deps)) {
                    Ok(()) => {
                        let list = &tasks::get(&self.tasks, id)
                            .map_or(Vec::new(), |t| t.blocked_by.clone());
                        self.info(if list.is_empty() {
                            format!("Task #{id} has no dependencies")
                        } else {
                            let ids: Vec<String> = list.iter().map(|d| format!("#{d}")).collect();
                            format!("Task #{id} depends on {}", ids.join(", "))
                        });
                        return;
                    }
                    // The popup stays open so the choice can be fixed.
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
        self.deps_form = Some(f);
    }

    /// `@`: opens the assign popup for a leaf task, or a parent (its open unassigned subtasks).
    fn open_assign(&mut self, id: u32, fresh: bool) {
        let Some(c) = &self.config else { return };
        let Some(p) = c.projects.get(self.tab) else {
            return;
        };
        if tasks::get(&self.tasks, id).is_none() {
            return;
        }
        if let Err(e) = tasks::assign_targets(&self.tasks, id) {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        let agents = p
            .agents
            .iter()
            .chain(p.repos.iter().flat_map(|r| &r.agents))
            .map(|a| a.id.clone())
            .collect();
        let scopes = std::iter::once(p.name.clone())
            .chain(
                p.repos
                    .iter()
                    .filter(|r| r.error.is_none())
                    .map(|r| r.id.clone()),
            )
            .collect();
        self.assigning = Some(Assign {
            task: id,
            fresh,
            step: AssignStep::Agent,
            agents,
            scopes,
            types: c.types.iter().map(|t| t.name.clone()).collect(),
            sel: 0,
            scope_sel: 0,
            type_sel: 0,
            name: String::new(),
        });
    }

    fn on_assign_key(&mut self, mut a: Assign, k: KeyEvent) {
        let len = match a.step {
            AssignStep::Agent => a.agents.len() + 1,
            AssignStep::Scope => a.scopes.len(),
            AssignStep::Type => a.types.len(),
            AssignStep::Name => 1,
        };
        let sel = match a.step {
            AssignStep::Scope => &mut a.scope_sel,
            AssignStep::Type => &mut a.type_sel,
            _ => &mut a.sel,
        };
        if a.step != AssignStep::Name {
            let mut labels = match a.step {
                AssignStep::Scope => a.scopes.clone(),
                AssignStep::Type => a.types.clone(),
                _ => a.agents.clone(),
            };
            if a.step == AssignStep::Agent {
                labels.push("+ New agent…".into());
            }
            if self.search.key(&labels, sel, k.code) {
                self.assigning = Some(a);
                return;
            }
        }
        match (a.step, k.code) {
            (_, KeyCode::Esc) => {
                if a.fresh {
                    self.info(format!("Task #{} created (unassigned)", a.task));
                }
                return;
            }
            (step, KeyCode::Tab | KeyCode::BackTab) if step != AssignStep::Agent => {
                let fwd = k.code == KeyCode::Tab;
                a.step = match (step, fwd) {
                    (AssignStep::Scope, true) | (AssignStep::Name, false) => AssignStep::Type,
                    (AssignStep::Type, true) | (AssignStep::Scope, false) => AssignStep::Name,
                    _ => AssignStep::Scope,
                };
                if a.step == AssignStep::Name && a.name.is_empty() {
                    a.name = a.types[a.type_sel].clone();
                }
            }
            (AssignStep::Name, KeyCode::Char(ch)) => a.name.push(ch),
            (AssignStep::Name, KeyCode::Backspace) => {
                a.name.pop();
            }
            (_, KeyCode::Char('j') | KeyCode::Down) if a.step != AssignStep::Name => {
                *sel = (*sel + 1) % len
            }
            (_, KeyCode::Char('k') | KeyCode::Up) if a.step != AssignStep::Name => {
                *sel = (*sel + len - 1) % len
            }
            (AssignStep::Agent, KeyCode::Enter) if a.sel == a.agents.len() => {
                if a.types.is_empty() {
                    self.message = Some(("There are no types in agents.toml".into(), true));
                } else {
                    a.step = AssignStep::Scope;
                }
            }
            (AssignStep::Agent, KeyCode::Enter) => {
                match self.assign_existing(a.task, &a.agents[a.sel]) {
                    Ok(m) => {
                        self.info(m);
                        return;
                    }
                    // The popup stays open so another agent can be picked.
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            (AssignStep::Scope, KeyCode::Enter) => a.step = AssignStep::Type,
            (AssignStep::Type, KeyCode::Enter) => {
                a.name = a.types[a.type_sel].clone();
                a.step = AssignStep::Name;
            }
            (AssignStep::Name, KeyCode::Enter) => match self.create_and_assign(&a) {
                Ok((m, is_err)) => {
                    self.message = Some((m, is_err));
                    return;
                }
                // The popup stays on the name step so it can be fixed.
                Err(e) => self.message = Some((format!("{e:#}"), true)),
            },
            _ => {}
        }
        self.assigning = Some(a);
    }

    /// The task and its prompt, freshly read; errors if it is gone or has subtasks.
    fn task_prompt(&self, id: u32) -> Result<String> {
        let all = tasks::load(&self.tasks_path)?;
        let t = tasks::get(&all, id).ok_or_else(|| anyhow!("no such task: #{id}"))?;
        if !tasks::children(&all, id).is_empty() {
            return Err(anyhow!("task #{id} has subtasks: assign a subtask"));
        }
        tasks::check_unblocked(&all, id)?;
        Ok(tasks::prompt_for(&all, t))
    }

    /// A worktree task gets its git worktree + branch (once) before its agent is told about it.
    /// Only for repo-level agents (`project/repo/agent`) of a git repo; returns the path.
    fn prepare_worktree(&mut self, task: u32, agent_or_scope: &str) -> Result<Option<PathBuf>> {
        let Some(t) = tasks::get(&self.tasks, task).filter(|t| t.worktree) else {
            return Ok(None);
        };
        if let Some(wt) = &t.wt {
            return Ok(Some(wt.path.clone()));
        }
        let repo = self
            .config
            .as_ref()
            .and_then(|c| {
                c.projects.iter().flat_map(|p| &p.repos).find(|r| {
                    r.id == agent_or_scope || r.agents.iter().any(|a| a.id == agent_or_scope)
                })
            })
            .map(|r| r.path.clone())
            .ok_or_else(|| {
                anyhow!(
                    "Task #{task} needs a worktree: pick a repo-level agent (a project-level agent has no repo)"
                )
            })?;
        let wt = worktree::create(&repo, task)?;
        let path = wt.path.clone();
        self.change_tasks(|t| {
            tasks::get_mut(t, task)?.wt = Some(wt);
            Ok(())
        })?;
        Ok(Some(path))
    }

    /// The leaf tasks to assign for `id` (see `tasks::assign_targets`), freshly read.
    fn assign_targets(&self, id: u32) -> Result<Vec<u32>> {
        tasks::assign_targets(&tasks::load(&self.tasks_path)?, id)
    }

    /// Assigns all `ids` to `agent`; only `ids[0]` counts as delivered when `first_notified`,
    /// the rest reach the agent through the hook.
    fn assign_all(&mut self, ids: &[u32], agent: &str, first_notified: bool) -> Result<()> {
        let now = tasks::now();
        self.change_tasks(|t| {
            for (n, &i) in ids.iter().enumerate() {
                tasks::assign(t, i, agent, n == 0 && first_notified, now)?;
            }
            Ok(())
        })
    }

    /// Assigns the task (a parent: its open unassigned subtasks) to an existing agent: a stopped
    /// one is started with the (first) task as its first prompt (no attach); a running one is only assigned.
    fn assign_existing(&mut self, parent: u32, agent: &str) -> Result<String> {
        let ids = self.assign_targets(parent)?;
        let task = ids[0];
        let mut wt_dirs = Vec::new();
        for &i in &ids {
            wt_dirs.extend(self.prepare_worktree(i, agent)?);
        }
        let text = self.task_prompt(task)?;
        let cfg = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow!("no config loaded"))?;
        let a = cfg.agent(agent)?;
        if !a.is_valid() {
            return Err(anyhow!(
                "'{agent}' is invalid (see its details), cannot assign"
            ));
        }
        let running = self.is_running(a, 1);
        if !running {
            let mut a = a.clone();
            a.extra_dirs.extend(wt_dirs);
            a.prompt = Some(text);
            a.prompt_is_task = true; // passed even when the saved session is resumed
            launch::start(cfg, &a, 1)?;
        }
        self.assign_all(&ids, agent, !running)?;
        let delivery = if running {
            let title = self.task_title(task);
            self.deliver_running(agent, &wake_line(task, &title))?
        } else {
            None
        };
        self.refresh();
        let what = targets_label(parent, &ids);
        Ok(match delivery {
            None => format!("{what} assigned to {agent} and started"),
            Some(Delivery::Woken) => {
                format!("{what} assigned to {agent} and delivered (the agent was woken up)")
            }
            Some(Delivery::Pending(st)) => format!(
                "{what} assigned to {agent} (it is {st}: it will see the task at its next step)"
            ),
        })
    }

    /// The task has a Markdown result file.
    pub fn has_result(&self, id: u32) -> bool {
        tasks::existing_result(&self.results_dir, id).is_some()
    }

    fn task_title(&self, id: u32) -> String {
        tasks::get(&self.tasks, id).map_or_else(String::new, |t| t.title.clone())
    }

    /// Tells a running agent about its task (shared by assign and send back): an idle/done agent
    /// gets `line` typed into its session, a working/blocked one is left to the hook (it might be
    /// showing an approval prompt). `None`: the agent is unknown or not running.
    fn deliver_running(&self, agent: &str, line: &str) -> Result<Option<Delivery>> {
        let cfg = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow!("no config loaded"))?;
        let Ok(a) = cfg.agent(agent) else {
            return Ok(None);
        };
        if !self.is_running(a, 1) {
            return Ok(None);
        }
        let st = launch::State::of(cfg, a, 1, &self.running);
        if !st.should_wake() {
            return Ok(Some(Delivery::Pending(st.label())));
        }
        tmux::send_line(&cfg.instance_session(a, 1), line)?;
        Ok(Some(Delivery::Woken))
    }

    /// `Space` on a task: done <-> todo, a task in review is approved.
    fn space_task(&mut self, pi: usize, id: u32) {
        let status = tasks::get(&self.tasks, id).map(|t| t.status);
        if status == Some(Status::Merge) {
            return self.approve_merge(pi, id);
        }
        let review = status == Some(Status::Review);
        match self.change_tasks(|t| tasks::toggle_done(t, id, tasks::now())) {
            Ok(()) => {
                self.follow_task(pi, id);
                if review {
                    self.info(format!("Task #{id} approved"));
                }
            }
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// `b` on a task: sends a review/done task back to its agent (doing again).
    fn back_task(&mut self, pi: usize, id: u32) {
        let agent = tasks::get(&self.tasks, id).and_then(|t| t.assignee.clone());
        if let Err(e) = self.change_tasks(|t| tasks::send_back(t, id)) {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        self.follow_task(pi, id);
        let line = rework_line(id, &self.task_title(id));
        self.notify_agent(id, agent, "sent back", &line);
    }

    /// `Space` on a task in merge: the agent is told to merge the branch into main, remove the
    /// worktree and branch, and mark the task done.
    fn approve_merge(&mut self, pi: usize, id: u32) {
        let agent = tasks::get(&self.tasks, id).and_then(|t| t.assignee.clone());
        if let Err(e) = self.change_tasks(|t| tasks::approve_merge(t, id)) {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        self.follow_task(pi, id);
        let line = merge_wake_line(id, &self.task_title(id));
        self.notify_agent(id, agent, "approved for merge", &line);
    }

    /// Delivers `line` to the task's agent and reports it as `Task #id <what> ...`.
    fn notify_agent(&mut self, id: u32, agent: Option<String>, what: &str, line: &str) {
        let delivery = match agent {
            Some(a) => self.deliver_running(&a, line),
            None => Ok(None),
        };
        self.message = Some(match delivery {
            Ok(None) => (
                format!("Task #{id} {what} (no running agent to notify)"),
                false,
            ),
            Ok(Some(Delivery::Woken)) => (
                format!("Task #{id} {what} and delivered (the agent was woken up)"),
                false,
            ),
            Ok(Some(Delivery::Pending(st))) => (
                format!("Task #{id} {what} (the agent is {st}: it will see it at its next step)"),
                false,
            ),
            Err(e) => (
                format!("Task #{id} {what}, but the agent could not be woken: {e:#}"),
                true,
            ),
        });
    }

    /// `w` on a task: shows the diff of its branch against main (diff command setting).
    fn diff_task(&mut self, id: u32) {
        let Some(t) = tasks::get(&self.tasks, id) else {
            return;
        };
        let Some(wt) = t.wt.clone().filter(|_| t.status != Status::Done) else {
            self.info(format!("Task #{id} has no open worktree"));
            return;
        };
        let prefix = self.config.as_ref().map_or_else(
            || Settings::default().tmux_prefix,
            |c| c.settings.tmux_prefix.clone(),
        );
        match editor::open_diff(&prefix, self.prefs.diff.as_deref(), &wt, id) {
            Ok(editor::Opened::Session(s)) => {
                self.pending_attach = Some(s);
                self.refresh();
            }
            Ok(editor::Opened::Gui(name)) => self.info(format!("Opened in {name}")),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// `o` on a task: opens its Markdown result in the viewer.
    fn open_result(&mut self, id: u32) {
        if !tasks::children(&self.tasks, id).is_empty() {
            self.message = Some((
                format!("Task #{id} has subtasks: open the result of a subtask"),
                true,
            ));
            return;
        }
        let Some(file) = tasks::existing_result(&self.results_dir, id) else {
            self.info(format!("Task #{id} has no result yet"));
            return;
        };
        let prefix = self.config.as_ref().map_or_else(
            || Settings::default().tmux_prefix,
            |c| c.settings.tmux_prefix.clone(),
        );
        match editor::open_viewer(&prefix, self.prefs.viewer.as_deref(), &file, id) {
            Ok(editor::Opened::Session(s)) => {
                self.pending_attach = Some(s);
                self.refresh();
            }
            Ok(editor::Opened::Gui(name)) => self.info(format!("Opened in {name}")),
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// Creates an agent (the task text is its stored first prompt), starts it and assigns the task.
    /// Returns (status message, is_error).
    fn create_and_assign(&mut self, a: &Assign) -> Result<(String, bool)> {
        let ids = self.assign_targets(a.task)?;
        for &i in &ids {
            self.prepare_worktree(i, &a.scopes[a.scope_sel])?;
        }
        let text = self.task_prompt(ids[0])?;
        let cfg = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow!("no config loaded"))?;
        let id = cfg.add_agent(
            &a.scopes[a.scope_sel],
            &a.types[a.type_sel],
            Some(a.name.trim()),
            Some(&text),
        )?;
        self.reload();
        let started = self.with_instance(&id, launch::start);
        self.assign_all(&ids, &id, true)?;
        self.refresh();
        let what = targets_label(a.task, &ids);
        Ok(match started {
            Ok(_) => (
                format!("{what} assigned to {id} (new agent) and started"),
                false,
            ),
            Err(e) => (
                format!("{what} assigned to {id}, but it failed to start: {e:#}"),
                true,
            ),
        })
    }

    fn report(&mut self, r: Result<String>) {
        self.message = Some(match r {
            Ok(m) => (m, false),
            Err(e) => (format!("{e:#}"), true),
        });
        self.refresh();
    }

    /// Animation clock: 10 frames per second since start.
    pub fn frame(&self) -> u64 {
        (self.started.elapsed().as_millis() / 100) as u64
    }

    /// Whether any agent instance is running (same rule as the UI's running count).
    pub fn any_running(&self) -> bool {
        self.config.as_ref().is_some_and(|c| {
            c.agents().any(|a| {
                self.states(a)
                    .iter()
                    .any(|s| !matches!(s, launch::State::Stopped | launch::State::Invalid))
            })
        })
    }

    /// Waits for an event (up to 100 ms while agents run for animation, else 250 ms) and handles it.
    pub fn tick(&mut self) -> Result<()> {
        let wait = if self.any_running() { 100 } else { 250 };
        if event::poll(Duration::from_millis(wait))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => self.on_key(k),
                Event::Mouse(m) => self.on_mouse(m),
                _ => {}
            }
        }
        if self.last_refresh.elapsed() >= REFRESH {
            self.refresh();
        }
        Ok(())
    }

    /// Left click selects a tab or row, the wheel moves the selection. Ignored while a popup is open.
    fn on_mouse(&mut self, m: MouseEvent) {
        let popup = self.settings.is_some()
            || self.config_menu.is_some()
            || self.project_menu.is_some()
            || self.project_form.is_some()
            || self.prompt_menu.is_some()
            || self.history_menu.is_some()
            || self.help
            || self.creating.is_some()
            || self.task_form.is_some()
            || self.day_form.is_some()
            || self.assigning.is_some()
            || self.filter_form.is_some()
            || self.channel_view.is_some()
            || self.deps_form.is_some()
            || self.confirm_delete_task.is_some()
            || self.confirm_delete.is_some()
            || self.confirm_stop.is_some()
            || self.confirm_fresh.is_some()
            || self.confirm_forget.is_some();
        if popup {
            return;
        }
        let pos = ratatui::layout::Position::new(m.column, m.row);
        match m.kind {
            MouseEventKind::ScrollDown => self.on_key(KeyEvent::from(KeyCode::Down)),
            MouseEventKind::ScrollUp => self.on_key(KeyEvent::from(KeyCode::Up)),
            MouseEventKind::Down(MouseButton::Left) => {
                let hits = self.hits.borrow();
                let row = hits.lists.iter().find_map(|&(r, lo, n, off)| {
                    // Inside the border only.
                    let inner = r.inner(ratatui::layout::Margin::new(1, 1));
                    (inner.contains(pos))
                        .then(|| lo + off + (m.row - inner.y) as usize)
                        .filter(|&i| i < lo + n)
                });
                drop(hits);
                if let Some(i) = row
                    && self.rows().get(i).is_some_and(|n| n.selectable())
                {
                    self.selected = i;
                    self.follow();
                }
            }
            _ => {}
        }
    }

    /// `P`: pick the project; Enter switches to it, `a` adds a project, `r` a repo to the selected one.
    fn on_project_menu_key(&mut self, sel: usize, k: KeyEvent) {
        let n = self.config.as_ref().map_or(0, |c| c.projects.len());
        let cwd = std::env::current_dir()
            .map(|d| config::pretty(&d))
            .unwrap_or_default();
        let form = |project| ProjectForm {
            project,
            naming: false,
            dir: cwd.clone(),
            name: String::new(),
            from_menu: true,
        };
        let names: Vec<String> = self.config.as_ref().map_or(Vec::new(), |c| {
            c.projects.iter().map(|p| p.name.clone()).collect()
        });
        let mut s = sel;
        if self.search.key(&names, &mut s, k.code) {
            self.project_menu = Some(s);
            return;
        }
        match k.code {
            KeyCode::Char('a') => self.project_form = Some(form(None)),
            KeyCode::Char('r') if n > 0 => self.project_form = Some(form(Some(sel))),
            KeyCode::Char('j') | KeyCode::Down if n > 0 => self.project_menu = Some((sel + 1) % n),
            KeyCode::Char('k') | KeyCode::Up if n > 0 => {
                self.project_menu = Some((sel + n - 1) % n)
            }
            KeyCode::Enter if n > 0 => {
                if sel != self.tab {
                    self.tab = sel;
                    self.selected = 0;
                    self.clamp_selected();
                    self.follow();
                }
                // Jump to the project's most recently opened window that still runs.
                self.pending_attach = self.last_window(sel);
            }
            KeyCode::Esc => {}
            _ => self.project_menu = Some(sel),
        }
    }

    /// Shell-like Tab completion of a path field: the common prefix, several matches open the
    /// dropdown, no match does nothing.
    fn complete(&mut self, text: &mut String, dirs_only: bool) {
        let (new, hints) = config::complete_path(text, dirs_only);
        *text = new;
        self.path_hints = hints;
        self.hint_sel = 0;
    }

    /// The add project / add repo popup: directory, then name (default: the folder name).
    fn on_project_form_key(&mut self, mut f: ProjectForm, k: KeyEvent) {
        let folder = |dir: &str| {
            config::expand(dir.trim())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        fn field(f: &mut ProjectForm) -> &mut String {
            if f.naming { &mut f.name } else { &mut f.dir }
        }
        match k.code {
            KeyCode::Tab if !f.naming => self.complete(&mut f.dir, true),
            KeyCode::Tab | KeyCode::BackTab => {
                self.path_hints.clear();
                f.naming = !f.naming;
                if f.naming && f.name.is_empty() {
                    f.name = folder(&f.dir);
                }
            }
            KeyCode::Esc if f.naming => f.naming = false,
            KeyCode::Esc => {
                if f.from_menu {
                    self.project_menu = Some(f.project.unwrap_or(self.tab));
                }
                return;
            }
            KeyCode::Char(ch) => field(&mut f).push(ch),
            KeyCode::Backspace => {
                field(&mut f).pop();
            }
            KeyCode::Enter if !f.naming => {
                if f.dir.trim().is_empty() {
                    self.message = Some(("Type a directory".into(), true));
                } else {
                    f.name = folder(&f.dir);
                    f.naming = true;
                }
            }
            KeyCode::Enter => {
                let name = f.name.trim().to_string();
                let res = match f.project {
                    None => config::add_project(&self.config_path, &name, &f.dir).map(|_| ()),
                    Some(i) => match self.config.as_ref().and_then(|c| c.projects.get(i)) {
                        Some(p) => config::add_repo(&p.file, &name, &f.dir),
                        None => Err(anyhow::anyhow!("no such project")),
                    },
                };
                if let Err(e) = res {
                    self.message = Some((format!("{e:#}"), true));
                    self.project_form = Some(f);
                    return;
                }
                self.reload();
                let projects = self.config.as_ref().map(|c| &c.projects);
                match f.project {
                    None => {
                        if let Some(i) =
                            projects.and_then(|ps| ps.iter().position(|p| p.name == name))
                        {
                            self.tab = i;
                            self.selected = 0;
                            self.clamp_selected();
                            self.follow();
                        }
                        self.info(format!("Project '{name}' added"));
                    }
                    Some(i) => {
                        self.tab = i;
                        self.clamp_selected();
                        self.info(format!("Repo '{name}' added"));
                    }
                }
                return;
            }
            _ => {}
        }
        self.project_form = Some(f);
    }

    fn on_config_menu_key(&mut self, sel: usize, k: KeyEvent) {
        let files = self.config_files();
        let n = files.len();
        let labels: Vec<String> = files.iter().map(|(_, p)| config::pretty(p)).collect();
        let mut s = sel;
        if self.search.key(&labels, &mut s, k.code) {
            self.config_menu = Some(s);
            return;
        }
        match k.code {
            KeyCode::Esc => {}
            KeyCode::Char('j') | KeyCode::Down => self.config_menu = Some((sel + 1) % n),
            KeyCode::Char('k') | KeyCode::Up => self.config_menu = Some((sel + n - 1) % n),
            KeyCode::Enter => {
                let settings = self
                    .config
                    .as_ref()
                    .map(|c| c.settings.clone())
                    .unwrap_or_default();
                let (label, file) = &files[sel];
                match editor::open_file(&settings, file, label) {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor started (reloads when saved)"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => self.config_menu = Some(sel),
        }
    }

    /// `P`: lists the predefined prompts; Enter types the selected one into the selected agent.
    fn on_prompt_menu_key(&mut self, (prompts, sel): (Vec<Prompt>, usize), k: KeyEvent) {
        let n = prompts.len();
        let labels: Vec<String> = prompts
            .iter()
            .map(|p| format!("{}: {}", p.name, p.text.replace('\n', " ")))
            .collect();
        let mut sel = sel;
        if self.search.key(&labels, &mut sel, k.code) {
            self.prompt_menu = Some((prompts, sel));
            return;
        }
        match k.code {
            KeyCode::Esc => {}
            KeyCode::Char('j') | KeyCode::Down => self.prompt_menu = Some((prompts, (sel + 1) % n)),
            KeyCode::Char('k') | KeyCode::Up => {
                self.prompt_menu = Some((prompts, (sel + n - 1) % n));
            }
            KeyCode::Enter => {
                let sent = match (&self.config, self.selected_instance()) {
                    (Some(c), Some((a, i))) if self.is_running(a, i) => {
                        tmux::send_line(&c.instance_session(a, i), &prompts[sel].text).map(|()| {
                            format!("Sent '{}' to {}", prompts[sel].name, a.instance_id(i))
                        })
                    }
                    _ => Err(anyhow!("select a running agent to send the prompt to")),
                };
                match sent {
                    Ok(m) => self.info(&m),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => self.prompt_menu = Some((prompts, sel)),
        }
    }

    fn on_settings_key(&mut self, mut s: SettingsMenu, k: KeyEvent) {
        if let Some(mut text) = s.editing.take() {
            match k.code {
                KeyCode::Esc => {}
                KeyCode::Char(ch) => {
                    text.push(ch);
                    s.editing = Some(text);
                }
                KeyCode::Backspace => {
                    text.pop();
                    s.editing = Some(text);
                }
                KeyCode::Tab if s.sel == 0 => {
                    self.complete(&mut text, false);
                    s.editing = Some(text);
                }
                KeyCode::Enter => {
                    let r = match s.sel {
                        2 => self.set_editor(text.trim()),
                        3 => self.set_viewer(text.trim()),
                        5 => self.set_diff(text.trim()),
                        8 => self.set_idle_minutes(text.trim()),
                        10 => self.set_mem_percent(text.trim()),
                        _ => self.set_config_path(text.trim()),
                    };
                    if let Err(e) = r {
                        self.message = Some((format!("{e:#}"), true));
                        s.editing = Some(text);
                    }
                }
                _ => s.editing = Some(text),
            }
            self.settings = Some(s);
            return;
        }
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Char('j' | 'k') | KeyCode::Down | KeyCode::Up => {
                s.sel = if matches!(k.code, KeyCode::Char('j') | KeyCode::Down) {
                    (s.sel + 1) % 12
                } else {
                    (s.sel + 11) % 12
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel == 4 => self.cycle_open_mode(),
            KeyCode::Enter | KeyCode::Char(' ') if s.sel == 6 => {
                self.prefs.lazygit = !self.prefs.lazygit;
                match self.prefs.save() {
                    Ok(()) => self.info(format!(
                        "Lazygit {}",
                        if self.prefs.lazygit { "on" } else { "off" }
                    )),
                    Err(e) => {
                        self.prefs.lazygit = !self.prefs.lazygit;
                        self.message = Some((format!("{e:#}"), true));
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel == 7 => {
                self.prefs.idle_stop = !self.prefs.idle_stop;
                match self.prefs.save() {
                    Ok(()) => self.info(format!(
                        "Idle auto-stop {}",
                        if self.prefs.idle_stop { "on" } else { "off" }
                    )),
                    Err(e) => {
                        self.prefs.idle_stop = !self.prefs.idle_stop;
                        self.message = Some((format!("{e:#}"), true));
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel == 11 => {
                self.prefs.mem_block = !self.prefs.mem_block;
                match self.prefs.save() {
                    Ok(()) => self.info(format!(
                        "RAM start guard {}",
                        if self.prefs.mem_block { "on" } else { "off" }
                    )),
                    Err(e) => {
                        self.prefs.mem_block = !self.prefs.mem_block;
                        self.message = Some((format!("{e:#}"), true));
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel == 9 => {
                self.prefs.mem_stop = !self.prefs.mem_stop;
                match self.prefs.save() {
                    Ok(()) => self.info(format!(
                        "RAM auto-stop {}",
                        if self.prefs.mem_stop { "on" } else { "off" }
                    )),
                    Err(e) => {
                        self.prefs.mem_stop = !self.prefs.mem_stop;
                        self.message = Some((format!("{e:#}"), true));
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if s.sel != 1 => {
                if k.code == KeyCode::Enter {
                    s.editing = Some(match s.sel {
                        2 => self.prefs.editor.clone().unwrap_or_default(),
                        3 => self.prefs.viewer.clone().unwrap_or_default(),
                        5 => self.prefs.diff.clone().unwrap_or_default(),
                        8 => self.prefs.idle_minutes().to_string(),
                        10 => self.prefs.mem_percent().to_string(),
                        _ => self
                            .prefs
                            .config_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                    });
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if !prefs::headroom_installed() {
                    self.message = Some(("headroom is not installed".into(), true));
                } else {
                    self.prefs.headroom = !self.prefs.headroom;
                    match self.prefs.save() {
                        Ok(()) => {
                            self.reload();
                            self.info(format!(
                                "Headroom {}",
                                if self.prefs.headroom { "on" } else { "off" }
                            ));
                        }
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                    }
                }
            }
            _ => {}
        }
        self.settings = Some(s);
    }

    /// Saves the idle auto-stop limit in minutes (empty = default). Nothing changes on error.
    fn set_idle_minutes(&mut self, input: &str) -> Result<()> {
        let new = match input {
            "" => None,
            t => match t.parse::<u32>() {
                Ok(m) if m > 0 => Some(m),
                _ => anyhow::bail!("Idle minutes: a whole number above 0"),
            },
        };
        let old = std::mem::replace(&mut self.prefs.idle_minutes, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.idle_minutes = old;
            return Err(e);
        }
        self.info(format!("Idle limit: {} min", self.prefs.idle_minutes()));
        Ok(())
    }

    /// Saves the RAM auto-stop threshold in percent (empty = default). Nothing changes on error.
    fn set_mem_percent(&mut self, input: &str) -> Result<()> {
        let new = match input {
            "" => None,
            t => match t.parse::<u8>() {
                Ok(p @ 1..=99) => Some(p),
                _ => anyhow::bail!("RAM threshold: a whole number from 1 to 99"),
            },
        };
        let old = std::mem::replace(&mut self.prefs.mem_percent, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.mem_percent = old;
            return Err(e);
        }
        self.info(format!("RAM threshold: {}%", self.prefs.mem_percent()));
        Ok(())
    }

    /// Validates and saves the editor command (empty = back to `projects.toml` / `nvim`). Nothing changes on error.
    fn set_editor(&mut self, input: &str) -> Result<()> {
        prefs::validate_editor(input).map_err(anyhow::Error::msg)?;
        let new = (!input.is_empty()).then(|| input.to_string());
        let old = std::mem::replace(&mut self.prefs.editor, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.editor = old;
            return Err(e);
        }
        self.reload();
        self.info("Editor command saved");
        Ok(())
    }

    /// Re-reads the git status of every project dir and repo (at most every 10 s) on a background
    /// thread, so a slow repo never blocks the UI.
    fn refresh_git(&mut self) {
        use std::sync::atomic::Ordering;
        if self
            .git_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
            || self.git_busy.swap(true, Ordering::AcqRel)
        {
            return;
        }
        self.git_at = Some(Instant::now());
        let dirs: Vec<PathBuf> = self
            .config
            .iter()
            .flat_map(|c| &c.projects)
            .flat_map(|p| {
                std::iter::once(p.dir.clone()).chain(p.repos.iter().map(|r| r.path.clone()))
            })
            .collect();
        let (map, busy) = (self.git.clone(), self.git_busy.clone());
        std::thread::spawn(move || {
            let new: HashMap<_, _> = dirs
                .into_iter()
                .filter_map(|d| worktree::git_stat(&d).map(|s| (d, s)))
                .collect();
            *map.lock().unwrap_or_else(|e| e.into_inner()) = new;
            busy.store(false, Ordering::Release);
        });
    }

    /// Git status of `dir` from the last background refresh.
    pub fn git_stat(&self, dir: &std::path::Path) -> Option<worktree::GitStat> {
        self.git
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(dir)
            .copied()
    }

    /// Switches to the next open mode (saved, applies at once). Closes an open split pane.
    fn cycle_open_mode(&mut self) {
        let old = self.prefs.open_mode;
        let new = self.open_mode().next();
        self.prefs.open_mode = Some(new);
        if let Err(e) = self.prefs.save() {
            self.prefs.open_mode = old;
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        // The split's direction changes with the mode, so any other mode closes it.
        if let Some(p) = self.viewer.take() {
            let _ = tmux::kill_pane(&p);
        }
        self.info(format!("Open mode: {}", new.name()));
    }

    /// Validates and saves the Markdown viewer command (empty = automatic). Takes effect at once.
    fn set_viewer(&mut self, input: &str) -> Result<()> {
        prefs::validate_viewer(input).map_err(anyhow::Error::msg)?;
        let new = (!input.is_empty()).then(|| input.to_string());
        let old = std::mem::replace(&mut self.prefs.viewer, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.viewer = old;
            return Err(e);
        }
        self.info("Markdown viewer saved");
        Ok(())
    }

    /// Validates and saves the diff command (empty = `git diff`). Takes effect at once.
    fn set_diff(&mut self, input: &str) -> Result<()> {
        prefs::validate_diff(input).map_err(anyhow::Error::msg)?;
        let new = (!input.is_empty()).then(|| input.to_string());
        let old = std::mem::replace(&mut self.prefs.diff, new);
        if let Err(e) = self.prefs.save() {
            self.prefs.diff = old;
            return Err(e);
        }
        self.info("Diff command saved");
        Ok(())
    }

    /// Validates and saves a new config path (empty = back to the default). Nothing changes on error.
    fn set_config_path(&mut self, input: &str) -> Result<()> {
        let (path, saved) = if input.is_empty() {
            (config::default_config_path(), None)
        } else {
            let p = config::expand(input);
            (p.clone(), Some(p))
        };
        Config::load(&path)?;
        let old = std::mem::replace(&mut self.prefs.config_path, saved);
        if let Err(e) = self.prefs.save() {
            self.prefs.config_path = old;
            return Err(e);
        }
        self.config_path = path;
        self.reload();
        self.refresh();
        Ok(())
    }

    fn on_key(&mut self, k: KeyEvent) {
        if !self.path_hints.is_empty() {
            let field = match (&mut self.project_form, &mut self.settings) {
                (Some(f), _) if !f.naming => Some(&mut f.dir),
                (_, Some(s)) if s.sel == 0 => s.editing.as_mut(),
                _ => None,
            };
            match field {
                Some(text) => {
                    if hint_key(&mut self.path_hints, &mut self.hint_sel, text, k.code) {
                        return;
                    }
                }
                None => self.path_hints.clear(),
            }
        }
        if let Some(s) = self.settings.take() {
            self.on_settings_key(s, k);
            return;
        }
        if let Some(sel) = self.project_menu.take() {
            self.on_project_menu_key(sel, k);
            return;
        }
        if let Some(f) = self.project_form.take() {
            self.on_project_form_key(f, k);
            return;
        }
        if let Some(sel) = self.config_menu.take() {
            self.on_config_menu_key(sel, k);
            return;
        }
        if let Some(m) = self.prompt_menu.take() {
            self.on_prompt_menu_key(m, k);
            return;
        }
        if let Some(m) = self.history_menu.take() {
            self.on_history_key(m, k);
            return;
        }
        if self.help {
            // Any key closes the help.
            self.help = false;
            return;
        }
        if let Some(c) = self.creating.take() {
            self.on_create_key(c, k);
            return;
        }
        if let Some(f) = self.task_form.take() {
            self.on_task_form_key(f, k);
            return;
        }
        if let Some(f) = self.day_form.take() {
            self.on_day_form_key(f, k);
            return;
        }
        if let Some(a) = self.assigning.take() {
            self.on_assign_key(a, k);
            return;
        }
        if let Some(f) = self.filter_form.take() {
            self.on_filter_key(f, k);
            return;
        }
        if let Some(c) = self.channel_view.take() {
            self.on_channel_key(c, k);
            return;
        }
        if let Some(f) = self.deps_form.take() {
            self.on_deps_key(f, k);
            return;
        }
        if let Some(id) = self.confirm_delete_task.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                match self.change_tasks(|t| tasks::delete(t, id)) {
                    Ok(()) => {
                        self.clamp_selected();
                        self.info(format!("Task #{id} deleted"));
                    }
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            } else {
                self.info("Delete cancelled");
            }
            return;
        }
        if let Some(id) = self.confirm_delete.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, _| {
                    launch::stop_all(c, a)?;
                    c.remove_agent(&id)?;
                    launch::clean_agent(a); // saved sessions and state files of the agent and its instances
                    Ok(format!("'{id}' deleted"))
                });
                self.reload();
                self.report(r);
            } else {
                self.info("Delete cancelled");
            }
            return;
        }
        if let Some(id) = self.confirm_fresh.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                self.reload();
                let r = self.with_instance(&id, |c, a, n| {
                    if tmux::has_session(&c.instance_session(a, n)) {
                        launch::stop(c, a, n)?;
                    }
                    launch::start_fresh(c, a, n)
                        .map(|_| format!("'{id}' restarted with a fresh conversation"))
                });
                self.report(r);
            } else {
                self.info("Fresh start cancelled");
            }
            return;
        }
        if let Some(id) = self.confirm_forget.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |_, a, n| {
                    launch::forget_instance(a, n);
                    Ok(format!("Saved session of '{id}' forgotten"))
                });
                self.report(r);
                self.clamp_selected();
            } else {
                self.info("Forget cancelled");
            }
            return;
        }
        if let Some(id) = self.confirm_stop.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('i')) {
                let r = self.with_instance(&id, |c, a, n| {
                    launch::stop(c, a, n).map(|_| format!("'{id}' stopped"))
                });
                self.report(r);
            } else {
                self.info("Stop cancelled");
            }
            return;
        }
        let n = self.rows().len();
        let node = self.selected_node();
        match k.code {
            KeyCode::Esc if !self.filter.is_empty() => {
                let node = self.selected_node();
                self.filter.clear();
                self.info("Filter cleared");
                self.keep_selection(node);
            }
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                self.selected = next_selectable(&self.rows(), self.selected, 1);
                self.follow();
            }
            KeyCode::Char('k') | KeyCode::Up if n > 0 => {
                self.selected = next_selectable(&self.rows(), self.selected, -1);
                self.follow();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                // Jump to the first row of the next / previous section (Project agents, Repos, Tasks).
                let rows = self.rows();
                let at = |f: fn(&Node) -> bool| rows.iter().position(f);
                let mut starts = vec![0];
                if let Some(i) = at(|n| matches!(n, Node::ReposHeader(_))) {
                    starts.push(next_selectable(&rows, i, 1));
                }
                if let Some(i) = at(|n| matches!(n, Node::TasksHeader(_))) {
                    starts.push(i);
                }
                starts.dedup();
                let cur = starts
                    .iter()
                    .rposition(|&i| i <= self.selected)
                    .unwrap_or(0);
                let n = starts.len();
                let next = if k.code == KeyCode::Tab {
                    (cur + 1) % n
                } else {
                    (cur + n - 1) % n
                };
                self.selected = starts[next];
                self.follow();
            }
            KeyCode::Char('P') if self.config.is_some() => self.project_menu = Some(self.tab),
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some(Node::DayGroup(pi, g)) = node {
                    if let Some(p) = self.project_name(pi) {
                        self.set_day_collapsed(&p, g, false);
                    }
                } else if let Some(k) = node.and_then(|n| self.group_key(n)) {
                    self.collapsed.remove(&k);
                }
            }
            // Space toggles the repo (on an agent: collapses its repo, like `h`).
            KeyCode::Char(' ') => match node {
                Some(Node::Repo(..)) => {
                    if let Some(k) = node.and_then(|n| self.group_key(n))
                        && !self.collapsed.remove(&k)
                    {
                        self.collapsed.insert(k);
                    }
                }
                Some(Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)) => {
                    let parent = Node::Repo(pi, ri);
                    self.collapsed.extend(self.group_key(parent));
                    self.select(parent);
                }
                Some(Node::DayGroup(pi, g)) => {
                    if let Some(p) = self.project_name(pi) {
                        let collapsed = self
                            .day_groups(&p)
                            .iter()
                            .any(|(k, m)| *k == g && self.day_collapsed(&p, g, m));
                        self.set_day_collapsed(&p, g, !collapsed);
                    }
                }
                Some(Node::Task(pi, id)) => self.space_task(pi, id),
                // The project is not collapsible; its agents have no collapsible parent.
                Some(
                    Node::Project(_)
                    | Node::ReposHeader(_)
                    | Node::TasksHeader(_)
                    | Node::ProjectAgent(..)
                    | Node::ProjectInstance(..),
                )
                | None => {}
            },
            KeyCode::Char('h') | KeyCode::Left => match node {
                Some(Node::DayGroup(pi, g)) => {
                    if let Some(p) = self.project_name(pi) {
                        self.set_day_collapsed(&p, g, true);
                    }
                }
                Some(Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..)) => {
                    let parent = Node::Repo(pi, ri);
                    self.collapsed.extend(self.group_key(parent));
                    self.select(parent);
                }
                // A subtask collapses its parent.
                Some(Node::Task(pi, id)) => {
                    let parent = tasks::get(&self.tasks, id).and_then(|t| t.parent);
                    match parent {
                        Some(pid) => {
                            self.collapsed.insert(task_key(pid));
                            self.select(Node::Task(pi, pid));
                        }
                        None => self.collapsed.extend(self.group_key(Node::Task(pi, id))),
                    }
                }
                Some(n) => self.collapsed.extend(self.group_key(n)),
                None => {}
            },
            // On a project or repo, Enter opens the editor; on an agent it starts/attaches Claude Code (below).
            KeyCode::Enter if matches!(node, Some(Node::Project(_) | Node::Repo(..))) => {
                self.open_editor()
            }
            KeyCode::Char('G')
                if matches!(
                    node,
                    Some(
                        Node::Repo(..)
                            | Node::Project(_)
                            | Node::ProjectAgent(..)
                            | Node::ProjectInstance(..)
                    )
                ) =>
            {
                self.open_lazygit()
            }
            // New repo in the current project; the directory defaults to the project's.
            KeyCode::Char('R') => match self.config.as_ref().and_then(|c| c.projects.get(self.tab))
            {
                Some(p) => {
                    self.project_form = Some(ProjectForm {
                        project: Some(self.tab),
                        naming: false,
                        dir: format!("{}/", config::pretty(&p.dir)),
                        name: String::new(),
                        from_menu: false,
                    })
                }
                None => self.message = Some(("No project yet: P, then a".into(), true)),
            },
            KeyCode::Char('r') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.reload();
                self.refresh();
            }
            KeyCode::Char('s') => {
                let r = self.with_selected(|c, a, n| {
                    launch::start(c, a, n)
                        .map(|s| format!("'{}' started ({s}), Enter: attach", a.instance_id(n)))
                });
                self.report(r);
            }
            KeyCode::Char('n') => {
                // New instance of the selected agent; selects and opens it.
                let r = self.with_selected(|c, a, _| {
                    let (n, s) = launch::spawn(c, a)?;
                    Ok((a.instance_id(n), s))
                });
                match r {
                    Ok((id, s)) => {
                        self.refresh();
                        if let Some(i) = self
                            .rows()
                            .iter()
                            .position(|&r| self.node_instance_id(r).as_deref() == Some(id.as_str()))
                        {
                            self.selected = i;
                        }
                        self.info(format!("'{id}' started"));
                        self.pending_attach = Some(s);
                    }
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('x') => {
                if let Some((a, n)) = self.selected_instance() {
                    let id = a.instance_id(n);
                    if self.is_running(a, n) {
                        self.message = Some((format!("Stop '{id}'? (y/n)"), true));
                        self.confirm_stop = Some(id);
                    } else {
                        self.info(format!("'{id}' is not running"));
                    }
                }
            }
            // Types /clear into the running agent (only when it waits for input), then attaches.
            KeyCode::Char('c') => {
                let r = self.with_selected(|c, a, n| {
                    let s = c.instance_session(a, n);
                    if !tmux::has_session(&s) {
                        launch::start(c, a, n)?;
                    } else if launch::State::of(c, a, n, &self.running).should_wake() {
                        tmux::send_line(&s, "/clear")?;
                    } else {
                        bail!("'{}' is busy; wait until it is idle", a.instance_id(n));
                    }
                    Ok(s)
                });
                match r {
                    Ok(s) => self.pending_attach = Some(s),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('F') => {
                let Some((a, n)) = self.selected_instance() else {
                    self.message = Some(("Select an agent or an instance".into(), true));
                    return;
                };
                let id = a.instance_id(n);
                if self.is_running(a, n) {
                    self.message = Some((
                        format!("Restart '{id}' with a fresh conversation? (y/n)"),
                        true,
                    ));
                    self.confirm_fresh = Some(id);
                } else {
                    let r = self.with_instance(&id, |c, a, n| {
                        launch::start_fresh(c, a, n)
                            .map(|s| format!("'{id}' started fresh ({s}), Enter: attach"))
                    });
                    self.report(r);
                }
            }
            KeyCode::Char('r') => {
                let Some(id) = self.selected_instance().map(|(a, n)| a.instance_id(n)) else {
                    self.message = Some(("Select an agent".into(), true));
                    return;
                };
                self.reload();
                let r = self.with_instance(&id, |c, a, n| {
                    if tmux::has_session(&c.instance_session(a, n)) {
                        launch::stop(c, a, n)?;
                    }
                    launch::start(c, a, n).map(|_| format!("'{id}' restarted"))
                });
                self.report(r);
            }
            KeyCode::Enter if matches!(node, Some(Node::ReposHeader(_))) => {
                self.message = Some(("Select a repo".into(), true));
            }
            KeyCode::Enter if matches!(node, Some(Node::TasksHeader(_) | Node::DayGroup(..))) => {
                self.message = Some(("Select a task (a: new task)".into(), true));
            }
            KeyCode::Enter if matches!(node, Some(Node::Task(..))) => {
                if let Some(Node::Task(pi, id)) = node {
                    // In review or merge, Enter opens the result (like `o`); edit otherwise.
                    if tasks::get(&self.tasks, id)
                        .is_some_and(|t| matches!(t.status, Status::Review | Status::Merge))
                    {
                        self.open_result(id);
                        return;
                    }
                    self.edit_task(pi, id);
                }
            }
            KeyCode::Enter => {
                // If not running, starts it, then attaches.
                let r = self.with_selected(|c, a, n| {
                    let s = c.instance_session(a, n);
                    if !tmux::has_session(&s) {
                        launch::start(c, a, n)?;
                    }
                    Ok(s)
                });
                match r {
                    Ok(s) => self.pending_attach = Some(s),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            KeyCode::Char('a')
                if matches!(
                    node,
                    Some(Node::TasksHeader(_) | Node::DayGroup(..) | Node::Task(..))
                ) =>
            {
                self.new_task(node);
            }
            KeyCode::Char('p')
                if !matches!(
                    node,
                    Some(Node::TasksHeader(_) | Node::DayGroup(..) | Node::Task(..))
                ) =>
            {
                self.open_prompts()
            }
            KeyCode::Char(c @ ('t' | 'm' | '>' | '<' | 'p')) => self.plan_key(node, c),
            KeyCode::Char('v')
                if matches!(
                    node,
                    Some(Node::TasksHeader(_) | Node::DayGroup(..) | Node::Task(..))
                ) =>
            {
                self.show_archived = !self.show_archived;
                self.clamp_selected();
                let what = if self.show_archived {
                    "shown"
                } else {
                    "hidden"
                };
                self.info(format!("Archived tasks {what}"));
            }
            KeyCode::Char('A') if matches!(node, Some(Node::TasksHeader(_) | Node::Task(..))) => {
                self.archive_key(node);
            }
            KeyCode::Char('b') if matches!(node, Some(Node::Task(..))) => {
                if let Some(Node::Task(pi, id)) = node {
                    self.back_task(pi, id);
                }
            }
            KeyCode::Char('w') if matches!(node, Some(Node::Task(..))) => {
                if let Some(Node::Task(_, id)) = node {
                    self.diff_task(id);
                }
            }
            KeyCode::Char('o') if matches!(node, Some(Node::Task(..))) => {
                if let Some(Node::Task(_, id)) = node {
                    self.open_result(id);
                }
            }
            KeyCode::Char('/') => self.open_filter(),
            KeyCode::Char('D') => self.open_deps(node),
            KeyCode::Char('@') => match node {
                Some(Node::Task(_, id)) => self.open_assign(id, false),
                _ => self.message = Some(("Select a task".into(), true)),
            },
            KeyCode::Char('a') => {
                let (Some(c), Some(node)) = (&self.config, node) else {
                    self.message = Some(("Select a project or repo".into(), true));
                    return;
                };
                // (scope id, error) of the project (project-level agent) or of the repo.
                let (scope, err) = match node {
                    Node::Project(pi)
                    | Node::ProjectAgent(pi, _)
                    | Node::ProjectInstance(pi, ..) => {
                        let p = &c.projects[pi];
                        (p.name.clone(), p.error.is_some())
                    }
                    Node::Repo(pi, ri) | Node::Agent(pi, ri, _) | Node::Instance(pi, ri, ..) => {
                        let r = &c.projects[pi].repos[ri];
                        (r.id.clone(), r.error.is_some())
                    }
                    Node::ReposHeader(_)
                    | Node::TasksHeader(_)
                    | Node::DayGroup(..)
                    | Node::Task(..) => {
                        self.message = Some(("Select a repo".into(), true));
                        return;
                    }
                };
                if err || c.types.is_empty() {
                    self.message = Some((
                        "The project or repo is invalid, or there are no types in agents.toml"
                            .into(),
                        true,
                    ));
                    return;
                }
                self.creating = Some(Create {
                    scope,
                    types: c.types.iter().map(|t| t.name.clone()).collect(),
                    sel: 0,
                    step: Step::Type,
                    name: String::new(),
                    prompt: String::new(),
                });
            }
            KeyCode::Char('d') if matches!(node, Some(Node::Task(..))) => {
                if let Some(Node::Task(_, id)) = node {
                    let n = tasks::children(&self.tasks, id).len();
                    let with = match n {
                        0 => String::new(),
                        n => format!(" and its {n} subtask(s)"),
                    };
                    self.message = Some((format!("Delete task #{id}{with}? (y/n)"), true));
                    self.confirm_delete_task = Some(id);
                }
            }
            KeyCode::Char('d') => match (node, self.selected_instance()) {
                (Some(Node::Agent(..) | Node::ProjectAgent(..)), Some((a, _))) => {
                    let id = a.id.clone();
                    self.message = Some((format!("Delete '{id}' (and stop it)? (y/n)"), true));
                    self.confirm_delete = Some(id);
                }
                // An instance (`~N`) is not stored: deleting a running one means stopping it (its saved
                // session stays, so the row stays as `resume`); a stopped one is forgotten.
                _ => match self.selected_instance().filter(|&(_, n)| n > 1) {
                    Some((a, n)) if self.is_running(a, n) => {
                        let id = a.instance_id(n);
                        self.message = Some((format!("Stop instance '{id}'? (y/n)"), true));
                        self.confirm_stop = Some(id);
                    }
                    Some((a, n)) => {
                        let id = a.instance_id(n);
                        self.message =
                            Some((format!("Forget saved session of '{id}'? (y/n)"), true));
                        self.confirm_forget = Some(id);
                    }
                    None => self.message = Some(("Select an agent or an instance".into(), true)),
                },
            },
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('S') => {
                self.settings = Some(SettingsMenu {
                    sel: 0,
                    editing: None,
                });
            }
            KeyCode::Char('C') => self.config_menu = Some(0),
            KeyCode::Char('M') => self.open_channel(),
            KeyCode::Char('H') => self.open_history(),
            KeyCode::Char('E') => {
                let settings = self
                    .config
                    .as_ref()
                    .map(|c| c.settings.clone())
                    .unwrap_or_default();
                match editor::open_file(&settings, &types_path(&self.config_path), "types") {
                    Ok(Some(s)) => {
                        self.pending_attach = Some(s);
                        self.refresh();
                    }
                    Ok(None) => self.info("Editor started (after saving: Ctrl+R)"),
                    Err(e) => self.message = Some((format!("{e:#}"), true)),
                }
            }
            _ => {}
        }
    }

    /// Id of an agent/instance row (`p/r/dev`, `p/r/dev~2`, `p/dev`).
    fn node_instance_id(&self, node: Node) -> Option<String> {
        let (a, n) = Self::node_instance(self.config.as_ref()?, node)?;
        Some(a.instance_id(n))
    }

    fn with_selected<T>(&self, f: impl FnOnce(&Config, &Agent, u32) -> Result<T>) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no config loaded"))?;
        let (a, n) = self
            .selected_instance()
            .ok_or_else(|| anyhow::anyhow!("select an agent"))?;
        f(c, a, n)
    }

    fn with_instance<T>(
        &self,
        id: &str,
        f: impl FnOnce(&Config, &Agent, u32) -> Result<T>,
    ) -> Result<T> {
        let c = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no config loaded"))?;
        let (a, n) = c.instance(id)?;
        f(c, a, n)
    }
}

#[cfg(test)]
mod nav_tests {
    use super::*;

    #[test]
    fn skips_repos_header_and_wraps() {
        let rows = [
            Node::Project(0),
            Node::ProjectAgent(0, 0),
            Node::ReposHeader(0),
            Node::Repo(0, 0),
        ];
        assert_eq!(next_selectable(&rows, 1, 1), 3);
        assert_eq!(next_selectable(&rows, 3, -1), 1);
        assert_eq!(next_selectable(&rows, 3, 1), 0);
        assert_eq!(next_selectable(&rows, 0, -1), 3);
    }

    #[test]
    fn only_headers_does_not_loop() {
        let rows = [Node::ReposHeader(0), Node::ReposHeader(0)];
        assert_eq!(next_selectable(&rows, 0, 1), 0);
        assert_eq!(next_selectable(&[], 0, 1), 0);
    }
}

#[cfg(test)]
mod task_tests {
    use super::*;

    #[test]
    fn wake_line_is_one_short_line() {
        assert_eq!(
            wake_line(3, "Fix\nthe  bug"),
            "AgentHome: task #3 was assigned to you: Fix the bug. Run `agenthome task show 3` for the details."
        );
        let l = wake_line(1, &"x".repeat(200));
        assert!(l.contains(&format!("{}...", "x".repeat(77))) && !l.contains('\n'));
    }

    #[test]
    fn rework_line_is_one_short_line() {
        assert_eq!(
            rework_line(3, "Fix\nthe  bug"),
            "AgentHome: task #3 was sent back for rework: Fix the bug. Run `agenthome task show 3` for the details."
        );
    }

    /// 2026-12-05 is a Saturday (the fixed "today" of these tests).
    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn press(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn type_str(app: &mut App, s: &str) {
        s.chars().for_each(|c| press(app, KeyCode::Char(c)));
    }

    /// An App over a temp config (project `shop`, repo `be`, type `dev`) and a temp tasks file.
    fn app(tag: &str) -> (App, PathBuf) {
        let base = std::env::temp_dir().join(format!("agenthome-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        config::write(
            &base.join("projects.toml"),
            "[[project]]\nname = \"shop\"\nfile = \"shop.toml\"\n",
        );
        config::write(
            &base.join("agents.toml"),
            "[[type]]\nname = \"dev\"\nrole = \"x\"\n",
        );
        config::write(
            &base.join("shop.toml"),
            "[[repo]]\nname = \"be\"\npath = \"./be\"\n",
        );
        std::fs::create_dir_all(base.join("be")).unwrap();
        let cfg = Config::load_with(&base.join("projects.toml"), &base.join("state/agents.json"))
            .unwrap();
        let tasks_path = base.join("state/tasks.json");
        let mut app = App::blank(base.join("projects.toml"), Prefs::default(), tasks_path);
        app.config = Some(cfg);
        app.fixed_today = Some(day(2026, 12, 5));
        (app, base)
    }

    #[test]
    fn tab_jumps_between_sections_and_p_picks_the_project() {
        let (mut app, base) = app("tabsec");
        assert_eq!(app.selected, 0);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected_node(), Some(Node::Repo(0, 0)));
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected_node(), Some(Node::TasksHeader(0)));
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.selected_node(), Some(Node::Project(0)));
        press(&mut app, KeyCode::BackTab);
        assert_eq!(app.selected_node(), Some(Node::TasksHeader(0)));
        press(&mut app, KeyCode::Char('P'));
        assert_eq!(app.project_menu, Some(0));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.project_menu, None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn list_search_like_vim() {
        let l: Vec<String> = ["alpha", "Beta", "gamma", "beta2"]
            .map(String::from)
            .to_vec();
        let (mut s, mut sel) = (ListSearch::default(), 0);
        let k = |s: &mut ListSearch, sel: &mut usize, c| s.key(&l, sel, c);
        assert!(
            !k(&mut s, &mut sel, KeyCode::Char('n')),
            "n without a search"
        );
        assert!(
            !k(&mut s, &mut sel, KeyCode::Char('j')),
            "other keys pass through"
        );
        // `/be` follows the first match (case-insensitive); Enter keeps it.
        for c in ['/', 'b', 'e'] {
            assert!(k(&mut s, &mut sel, KeyCode::Char(c)));
        }
        assert_eq!((sel, s.typing), (1, true));
        assert!(
            k(&mut s, &mut sel, KeyCode::Char('x')) && sel == 0,
            "no match: stays at start"
        );
        k(&mut s, &mut sel, KeyCode::Backspace);
        k(&mut s, &mut sel, KeyCode::Enter);
        assert_eq!((sel, s.typing), (1, false));
        // n / N wrap around.
        k(&mut s, &mut sel, KeyCode::Char('n'));
        assert_eq!(sel, 3);
        k(&mut s, &mut sel, KeyCode::Char('n'));
        assert_eq!(sel, 1);
        k(&mut s, &mut sel, KeyCode::Char('N'));
        assert_eq!(sel, 3);
        // Esc while typing restores the selection and clears the pattern.
        k(&mut s, &mut sel, KeyCode::Char('/'));
        k(&mut s, &mut sel, KeyCode::Char('g'));
        assert_eq!(sel, 2);
        k(&mut s, &mut sel, KeyCode::Esc);
        assert_eq!((sel, s.query.as_str()), (3, ""));
        // A search of another list is not repeated by `n`.
        let other = vec!["x".to_string()];
        assert!(!s.key(&other, &mut sel, KeyCode::Char('n')));
        assert!(!s.key(&[], &mut sel, KeyCode::Char('/')), "empty list");
    }

    #[test]
    fn project_picker_search() {
        let (mut app, base) = app("picksearch");
        press(&mut app, KeyCode::Char('P'));
        type_str(&mut app, "/sh");
        assert_eq!(app.search_line().as_deref(), Some("/sh▏"));
        press(&mut app, KeyCode::Enter);
        assert!(app.search_line().is_none() && app.project_menu == Some(0));
        // `a` still adds a project once the search is done.
        press(&mut app, KeyCode::Char('a'));
        assert!(app.project_form.is_some());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn picker_adds_project_and_repo() {
        let (mut app, base) = app("addproj");
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        std::fs::create_dir_all(base.join("code/api")).unwrap();
        let dir = base.join("code").display().to_string();
        // New project: a, directory, Enter, name (default: folder name), Enter.
        press(&mut app, KeyCode::Char('P'));
        press(&mut app, KeyCode::Char('a'));
        app.project_form.as_mut().unwrap().dir = dir.clone();
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.project_form.as_ref().unwrap().name, "code");
        press(&mut app, KeyCode::Enter);
        assert!(app.project_form.is_none(), "{:?}", app.message);
        let names: Vec<_> = app
            .config
            .as_ref()
            .unwrap()
            .projects
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert_eq!(names, ["shop", "code"]);
        assert_eq!(app.tab, 1);
        assert_eq!(
            app.config.as_ref().unwrap().projects[1].dir,
            base.join("code")
        );
        // Duplicate name: error, the form stays open.
        press(&mut app, KeyCode::Char('P'));
        press(&mut app, KeyCode::Char('a'));
        app.project_form.as_mut().unwrap().dir = dir.clone();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert!(app.project_form.is_some());
        assert!(app.message.as_ref().unwrap().1);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Esc);
        assert!(app.project_form.is_none() && app.project_menu.is_none());
        // New repo in the selected project (code).
        press(&mut app, KeyCode::Char('P'));
        press(&mut app, KeyCode::Char('r'));
        app.project_form.as_mut().unwrap().dir = format!("{dir}/api");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert!(app.project_form.is_none(), "{:?}", app.message);
        // R in the main view: the directory starts at the project's, Esc closes without the picker.
        press(&mut app, KeyCode::Char('R'));
        assert!(app.project_form.as_ref().unwrap().dir.ends_with("code/"));
        type_str(&mut app, "web");
        press(&mut app, KeyCode::Enter); // to the name, defaulting to the folder
        assert_eq!(app.project_form.as_ref().unwrap().name, "web");
        press(&mut app, KeyCode::BackTab); // back to the directory
        assert!(!app.project_form.as_ref().unwrap().naming);
        // Tab completes the directory first: `code/a` -> `code/api/`.
        app.project_form.as_mut().unwrap().dir = format!("{dir}/a");
        press(&mut app, KeyCode::Tab);
        let pf = app.project_form.as_ref().unwrap();
        assert!(!pf.naming && pf.dir == format!("{dir}/api/"));
        // No match: Tab stays on the directory.
        app.project_form.as_mut().unwrap().dir = format!("{dir}/zz");
        press(&mut app, KeyCode::Tab);
        let pf = app.project_form.as_ref().unwrap();
        assert!(!pf.naming && pf.dir == format!("{dir}/zz") && app.path_hints.is_empty());
        // Several matches: a dropdown; Tab moves, Enter picks, the form stays on the directory.
        std::fs::create_dir_all(base.join("code/app")).unwrap();
        app.project_form.as_mut().unwrap().dir = format!("{dir}/a");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.path_hints, ["api/", "app/"]);
        assert_eq!(app.project_form.as_ref().unwrap().dir, format!("{dir}/ap"));
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Enter);
        let pf = app.project_form.as_ref().unwrap();
        assert!(!pf.naming && pf.dir == format!("{dir}/app/") && app.path_hints.is_empty());
        app.project_form.as_mut().unwrap().dir = format!("{dir}/api/");
        press(&mut app, KeyCode::Esc);
        assert!(app.project_form.is_none() && app.project_menu.is_none());
        let p = &app.config.as_ref().unwrap().projects[1];
        assert_eq!(p.repos.len(), 1);
        assert_eq!(
            (p.repos[0].name.as_str(), &p.repos[0].path),
            ("api", &base.join("code/api"))
        );
        // Missing directory: error.
        assert!(config::add_repo(&p.file, "x", &format!("{dir}/nope")).is_err());
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn tasks_section_in_rows_and_collapse() {
        let (mut app, base) = app("rows");
        assert_eq!(
            app.rows(),
            vec![
                Node::Project(0),
                Node::ReposHeader(0),
                Node::Repo(0, 0),
                Node::TasksHeader(0)
            ]
        );
        let mut t = Vec::new();
        let p = tasks::add(&mut t, "shop", "P", "", None).unwrap();
        let s = tasks::add(&mut t, "shop", "S", "", Some(p)).unwrap();
        tasks::add(&mut t, "other", "X", "", None).unwrap();
        app.tasks = t;
        let tail = [
            Node::TasksHeader(0),
            Node::DayGroup(0, DayGroup::NoDate),
            Node::Task(0, p),
            Node::Task(0, s),
        ];
        assert_eq!(app.rows()[3..], tail);
        // `h` on the subtask collapses and selects the parent; `l` expands.
        app.selected = 6;
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.rows()[3..], tail[..3]);
        assert_eq!(app.selected_node(), Some(Node::Task(0, p)));
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.rows()[3..], tail);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn archive_keys_and_show_archived() {
        let (mut app, base) = app("archive");
        let mut t = Vec::new();
        let p = tasks::add(&mut t, "shop", "P", "", None).unwrap(); // 1
        let s = tasks::add(&mut t, "shop", "S", "", Some(p)).unwrap(); // 2
        let solo = tasks::add(&mut t, "shop", "Solo", "", None).unwrap(); // 3
        let open = tasks::add(&mut t, "shop", "Open", "", None).unwrap(); // 4
        tasks::add(&mut t, "shop", "S2", "", Some(p)).unwrap(); // 5
        tasks::set_status(&mut t, s, tasks::Status::Done, 0).unwrap();
        tasks::set_status(&mut t, solo, tasks::Status::Done, 0).unwrap();
        tasks::save(&app.tasks_path, &t).unwrap();
        app.tasks = t;
        let ids = |a: &App| {
            a.rows()
                .iter()
                .filter_map(|n| match n {
                    Node::Task(_, id) => Some(*id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&app), [1, 2, 5, 3, 4]);
        // Not done / subtask: error, nothing changes.
        for id in [open, s] {
            app.select(Node::Task(0, id));
            press(&mut app, KeyCode::Char('A'));
            assert!(app.message.as_ref().unwrap().1);
        }
        assert_eq!(tasks::archived_count(&app.tasks, "shop"), 0);
        // Archive a done task: it disappears (selection stays valid).
        app.select(Node::Task(0, solo));
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(ids(&app), [1, 2, 5, 4]);
        assert!(app.selected < app.rows().len());
        assert_eq!(tasks::load(&app.tasks_path).unwrap(), app.tasks);
        // `v` shows it; `A` on it restores it.
        press(&mut app, KeyCode::Char('v'));
        assert!(app.show_archived);
        assert_eq!(ids(&app), [1, 2, 5, 3, 4]);
        app.select(Node::Task(0, solo));
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(tasks::archived_count(&app.tasks, "shop"), 0);
        // `A` on the header archives all done top-level tasks (the parent is not done).
        app.select(Node::TasksHeader(0));
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(app.message.as_ref().unwrap().0, "Archived 1 task(s)");
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(app.message.as_ref().unwrap().0, "No done tasks to archive");
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(ids(&app), [1, 2, 5, 4]);
        // Hidden archived subtree: parent + children go together.
        app.select(Node::Task(0, 5));
        press(&mut app, KeyCode::Char(' '));
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Char('A'));
        assert_eq!(ids(&app), [4]);
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(ids(&app), [1, 2, 5, 3, 4]);
        assert_eq!(tasks::archived_count(&app.tasks, "shop"), 2);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn task_keys_create_edit_toggle_delete() {
        let (mut app, base) = app("keys");
        app.selected = 3; // Tasks header (selectable)
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Enter); // empty title: the popup stays
        assert!(app.task_form.is_some());
        type_str(&mut app, "Top");
        press(&mut app, KeyCode::Enter);
        type_str(&mut app, "desc");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc); // leave unassigned
        assert!(app.task_form.is_none());
        assert_eq!(app.selected_node(), Some(Node::Task(0, 1)));
        // `a` on a task: subtask; on the subtask: sibling under the same parent.
        press(&mut app, KeyCode::Char('a'));
        type_str(&mut app, "Sub1");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('a'));
        type_str(&mut app, "Sub2");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            app.tasks.iter().map(|t| t.parent).collect::<Vec<_>>(),
            vec![None, Some(1), Some(1)]
        );
        // Enter edits (prefilled).
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.task_form.as_ref().unwrap().description, "desc");
        press(&mut app, KeyCode::Char('!'));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert!(app.assigning.is_none(), "editing must not open assign");
        assert_eq!(app.tasks[0].title, "Top!");
        // Space: the parent refuses, a subtask toggles (and it is persisted).
        press(&mut app, KeyCode::Char(' '));
        assert!(app.message.as_ref().unwrap().1);
        app.select(Node::Task(0, 2));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.tasks[1].status, tasks::Status::Done);
        assert_eq!(tasks::load(&app.tasks_path).unwrap(), app.tasks);
        // `@` on a parent with an open unassigned subtask: the popup opens.
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Char('@'));
        assert_eq!(app.assigning.as_ref().unwrap().task, 1);
        press(&mut app, KeyCode::Esc);
        // `d` + y deletes the parent with its subtasks; n cancels.
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.tasks.len(), 3);
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('y'));
        assert!(app.tasks.is_empty());
        assert!(app.selected < app.rows().len());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn create_agent_popup_tab_cycles_fields() {
        let (mut app, base) = app("create-tab");
        app.creating = Some(Create {
            scope: "shop".into(),
            types: vec!["dev".into()],
            sel: 0,
            step: Step::Type,
            name: String::new(),
            prompt: String::new(),
        });
        let step = |app: &App| app.creating.as_ref().unwrap().step;
        press(&mut app, KeyCode::Tab);
        assert!(step(&app) == Step::Name);
        assert_eq!(app.creating.as_ref().unwrap().name, "dev");
        press(&mut app, KeyCode::Tab);
        assert!(step(&app) == Step::Prompt);
        press(&mut app, KeyCode::Tab);
        assert!(step(&app) == Step::Type);
        press(&mut app, KeyCode::BackTab);
        assert!(step(&app) == Step::Prompt);
        press(&mut app, KeyCode::BackTab);
        assert!(step(&app) == Step::Name);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn assign_popup_lists_agents_and_new_agent_scopes() {
        let (mut app, base) = app("assign");
        let mut t = Vec::new();
        tasks::add(&mut t, "shop", "T", "", None).unwrap();
        app.tasks = t;
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Char('@'));
        let a = app.assigning.as_ref().unwrap();
        assert!(a.agents.is_empty());
        assert_eq!(a.scopes, vec!["shop", "shop/be"]);
        press(&mut app, KeyCode::Enter); // "+ New agent…" is the only row
        assert!(app.assigning.as_ref().unwrap().step == AssignStep::Scope);
        // Tab / Shift+Tab cycle scope, type, name; the name defaults to the type.
        press(&mut app, KeyCode::Tab);
        assert!(app.assigning.as_ref().unwrap().step == AssignStep::Type);
        press(&mut app, KeyCode::Tab);
        let a = app.assigning.as_ref().unwrap();
        assert!(a.step == AssignStep::Name && a.name == a.types[a.type_sel]);
        press(&mut app, KeyCode::Tab);
        assert!(app.assigning.as_ref().unwrap().step == AssignStep::Scope);
        press(&mut app, KeyCode::BackTab);
        assert!(app.assigning.as_ref().unwrap().step == AssignStep::Name);
        press(&mut app, KeyCode::Esc);
        assert!(app.assigning.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn assign_popup_opens_on_parent_with_open_subtasks() {
        let (mut app, base) = app("assign-parent");
        let mut t = Vec::new();
        tasks::add(&mut t, "shop", "P", "", None).unwrap();
        tasks::add(&mut t, "shop", "S", "", Some(1)).unwrap();
        app.tasks = t;
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Char('@'));
        assert_eq!(app.assigning.as_ref().unwrap().task, 1);
        assert_eq!(targets_label(1, &[2, 3]), "Tasks #2, #3 (subtasks of #1)");
        assert_eq!(targets_label(4, &[4]), "Task #4");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn creating_a_task_opens_assign_and_esc_leaves_it_unassigned() {
        let (mut app, base) = app("create-assign");
        app.select(Node::TasksHeader(0));
        press(&mut app, KeyCode::Char('a'));
        type_str(&mut app, "New");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let a = app.assigning.as_ref().unwrap();
        assert_eq!(a.task, 1);
        assert!(a.fresh && a.step == AssignStep::Agent);
        assert!(app.rows()[app.selected] == Node::Task(0, 1));
        press(&mut app, KeyCode::Esc);
        assert!(app.assigning.is_none());
        assert_eq!(app.tasks.len(), 1);
        assert_eq!(app.tasks[0].assignee, None);
        assert_eq!(
            app.message.as_ref().unwrap().0,
            "Task #1 created (unassigned)"
        );
        // A subtask opens it too.
        press(&mut app, KeyCode::Char('a'));
        type_str(&mut app, "Sub");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.assigning.as_ref().unwrap().task, 2);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.tasks[1].assignee, None);
        // `@` still opens a non-fresh popup.
        press(&mut app, KeyCode::Char('@'));
        assert!(!app.assigning.as_ref().unwrap().fresh);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn tasks_header_is_selectable() {
        let rows = [Node::Repo(0, 0), Node::TasksHeader(0), Node::Task(0, 1)];
        assert_eq!(next_selectable(&rows, 0, 1), 1);
    }

    /// Adds a top-level task (id returned) to `app.tasks`.
    fn put(app: &mut App, title: &str, d: Option<NaiveDate>, pr: Priority) -> u32 {
        tasks::add_planned(&mut app.tasks, "shop", title, "", None, d, pr).unwrap()
    }

    /// Saves `app.tasks` so that `change_tasks` (which re-reads the file) sees them.
    fn save(app: &App) {
        tasks::save(&app.tasks_path, &app.tasks).unwrap();
    }

    #[test]
    fn day_groups_rows_and_collapse() {
        let (mut app, base) = app("groups");
        let t = day(2026, 12, 5);
        let over = put(&mut app, "over", Some(day(2026, 12, 1)), Priority::None); // 1
        let past = put(&mut app, "past", Some(day(2026, 12, 2)), Priority::None); // 2
        let low = put(&mut app, "low", Some(t), Priority::None); // 3
        let high = put(&mut app, "high", Some(t), Priority::High); // 4
        let tom = put(&mut app, "tom", Some(day(2026, 12, 6)), Priority::None); // 5
        let nod = put(&mut app, "nod", None, Priority::None); // 6
        let sub = tasks::add(&mut app.tasks, "shop", "sub", "", Some(high)).unwrap(); // 7
        tasks::set_status(&mut app.tasks, past, tasks::Status::Done, 0).unwrap();
        let g = |d| Node::DayGroup(0, d);
        let task = |id| Node::Task(0, id);
        let mut tail = vec![
            Node::TasksHeader(0),
            g(DayGroup::Overdue),
            task(over),
            g(DayGroup::Day(day(2026, 12, 2))), // past and all done: collapsed
            g(DayGroup::Day(t)),
            task(high),
            task(sub),
            task(low),
            g(DayGroup::Day(day(2026, 12, 6))),
            task(tom),
            g(DayGroup::NoDate),
            task(nod),
        ];
        assert_eq!(app.rows()[3..], tail);
        assert_eq!(app.day_group_view(0, DayGroup::Day(t)), (false, 2));
        assert_eq!(
            app.day_group_view(0, DayGroup::Day(day(2026, 12, 2))),
            (true, 1)
        );
        // `l` / Space expand the default-collapsed group, `h` collapses it again.
        app.select(g(DayGroup::Day(day(2026, 12, 2))));
        press(&mut app, KeyCode::Char('l'));
        tail.insert(4, task(past));
        assert_eq!(app.rows()[3..], tail);
        press(&mut app, KeyCode::Char('h'));
        tail.remove(4);
        assert_eq!(app.rows()[3..], tail);
        press(&mut app, KeyCode::Char(' '));
        tail.insert(4, task(past));
        assert_eq!(app.rows()[3..], tail);
        press(&mut app, KeyCode::Char(' '));
        tail.remove(4);
        assert_eq!(app.rows()[3..], tail);
        // A normal group collapses with `h` (selection stays on the header) and Space toggles.
        app.select(g(DayGroup::Day(t)));
        press(&mut app, KeyCode::Char('h'));
        assert!(app.collapsed.contains("day:shop:2026-12-05"));
        assert_eq!(app.selected_node(), Some(g(DayGroup::Day(t))));
        assert_eq!(app.rows()[3..8], tail[..5].to_vec()[..5]);
        assert_eq!(app.rows()[8], g(DayGroup::Day(day(2026, 12, 6))));
        assert_eq!(app.day_group_view(0, DayGroup::Day(t)), (true, 2));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.rows()[3..], tail);
        // Empty groups do not show: archive the only task of a day.
        app.tasks.retain(|x| x.id != tom);
        assert!(!app.rows().contains(&g(DayGroup::Day(day(2026, 12, 6)))));
        assert!(app.selected_node().is_some());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn plan_keys_today_move_shift_priority() {
        let (mut app, base) = app("plan");
        let t = day(2026, 12, 5);
        let a = put(&mut app, "A", Some(day(2026, 12, 20)), Priority::None);
        let b = put(&mut app, "B", Some(t), Priority::None);
        let sub = tasks::add(&mut app.tasks, "shop", "S", "", Some(b)).unwrap();
        save(&app);
        let day_of = |app: &App, id| tasks::get(&app.tasks, id).unwrap().day;
        // `t`: today; the selection follows the task to its new row.
        app.select(Node::Task(0, a));
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(day_of(&app, a), Some(t));
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        assert_eq!(tasks::load(&app.tasks_path).unwrap(), app.tasks);
        // `>` / `<` shift by a day; the task changes group and stays selected.
        press(&mut app, KeyCode::Char('>'));
        assert_eq!(day_of(&app, a), Some(day(2026, 12, 6)));
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        assert_eq!(
            app.message.as_ref().unwrap().0,
            "Task #1 moved to Tomorrow · 2026-12-06"
        );
        app.on_key(KeyEvent::new(KeyCode::Char('<'), KeyModifiers::SHIFT));
        press(&mut app, KeyCode::Char('<'));
        assert_eq!(day_of(&app, a), Some(day(2026, 12, 4)));
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        // `p` cycles the priority.
        for want in [Priority::Low, Priority::Med, Priority::High, Priority::None] {
            press(&mut app, KeyCode::Char('p'));
            assert_eq!(tasks::get(&app.tasks, a).unwrap().priority, want);
        }
        press(&mut app, KeyCode::Char('p'));
        assert_eq!(app.message.as_ref().unwrap().0, "Task #1 priority: low");
        // `m`: popup prefilled with the day; the first typed char replaces it.
        press(&mut app, KeyCode::Char('m'));
        assert_eq!(app.day_form.as_ref().unwrap().input, "2026-12-04");
        type_str(&mut app, "bogus");
        press(&mut app, KeyCode::Enter);
        assert!(app.day_form.is_some(), "an error keeps the popup");
        assert!(app.message.as_ref().unwrap().0.starts_with("invalid day"));
        assert!(app.message.as_ref().unwrap().1);
        assert_eq!(day_of(&app, a), Some(day(2026, 12, 4)));
        for _ in 0..5 {
            press(&mut app, KeyCode::Backspace);
        }
        type_str(&mut app, "mon");
        press(&mut app, KeyCode::Enter);
        assert!(app.day_form.is_none());
        assert_eq!(day_of(&app, a), Some(day(2026, 12, 7)));
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        press(&mut app, KeyCode::Char('m'));
        type_str(&mut app, "none");
        press(&mut app, KeyCode::Enter);
        assert_eq!(day_of(&app, a), None);
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Esc);
        assert!(app.day_form.is_none());
        assert_eq!(day_of(&app, a), None);
        // `>` on a task without a day counts from today.
        press(&mut app, KeyCode::Char('>'));
        assert_eq!(day_of(&app, a), Some(day(2026, 12, 6)));
        // A moved task lands in a collapsed group: the group opens, the task is selected.
        app.collapsed.insert("day:shop:2026-12-09".into());
        press(&mut app, KeyCode::Char('m'));
        type_str(&mut app, "12-09");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.selected_node(), Some(Node::Task(0, a)));
        // A subtask follows its parent: errors, nothing changes.
        app.select(Node::Task(0, sub));
        for k in ['t', 'm', '>', '<', 'p'] {
            press(&mut app, KeyCode::Char(k));
            let (m, err) = app.message.clone().unwrap();
            assert!(m.contains("use the parent task") && err, "{k}: {m}");
            assert!(app.day_form.is_none());
        }
        assert_eq!(day_of(&app, sub), None);
        assert_eq!(
            tasks::get(&app.tasks, sub).unwrap().priority,
            Priority::None
        );
        // On a header: nothing to plan.
        app.select(Node::TasksHeader(0));
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.message.as_ref().unwrap().0, "Select a task");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn space_follows_the_task_to_its_new_group() {
        let (mut app, base) = app("space");
        let over = put(&mut app, "over", Some(day(2026, 12, 1)), Priority::None);
        put(&mut app, "other", Some(day(2026, 12, 1)), Priority::None);
        save(&app);
        app.select(Node::Task(0, over));
        // Done and past: it leaves Overdue for its own day; that group opens and the cursor follows.
        press(&mut app, KeyCode::Char(' '));
        let g = Node::DayGroup(0, DayGroup::Day(day(2026, 12, 1)));
        let rows = app.rows();
        let gi = rows.iter().position(|&r| r == g).unwrap();
        assert_eq!(rows[gi + 1], Node::Task(0, over));
        assert_eq!(app.selected_node(), Some(Node::Task(0, over)));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn new_task_day_follows_the_selected_row() {
        let (mut app, base) = app("newday");
        let t = day(2026, 12, 5);
        let far = put(&mut app, "far", Some(day(2026, 12, 24)), Priority::None);
        put(&mut app, "x", None, Priority::None);
        put(&mut app, "late", Some(day(2026, 12, 1)), Priority::None);
        save(&app);
        let create = |app: &mut App, from: Node, title: &str| -> u32 {
            app.select(from);
            press(app, KeyCode::Char('a'));
            type_str(app, title);
            press(app, KeyCode::Enter);
            press(app, KeyCode::Enter);
            press(app, KeyCode::Esc);
            let id = app.tasks.iter().map(|t| t.id).max().unwrap();
            assert_eq!(app.selected_node(), Some(Node::Task(0, id)));
            id
        };
        let day_of = |app: &App, id| tasks::get(&app.tasks, id).unwrap().day;
        let c = create(&mut app, Node::TasksHeader(0), "from header");
        assert_eq!(day_of(&app, c), Some(t));
        let c = create(
            &mut app,
            Node::DayGroup(0, DayGroup::Day(day(2026, 12, 24))),
            "on day",
        );
        assert_eq!(day_of(&app, c), Some(day(2026, 12, 24)));
        let c = create(&mut app, Node::DayGroup(0, DayGroup::NoDate), "no date");
        assert_eq!(day_of(&app, c), None);
        let c = create(&mut app, Node::DayGroup(0, DayGroup::Overdue), "overdue");
        assert_eq!(day_of(&app, c), Some(t));
        // On a task: a subtask, without a day.
        let c = create(&mut app, Node::Task(0, far), "sub");
        assert_eq!(tasks::get(&app.tasks, c).unwrap().parent, Some(far));
        assert_eq!(day_of(&app, c), None);
        // Creating on a collapsed group reveals the new task.
        let g = DayGroup::Day(day(2026, 12, 24));
        app.select(Node::DayGroup(0, g));
        press(&mut app, KeyCode::Char('h'));
        let c = create(&mut app, Node::DayGroup(0, g), "again");
        assert_eq!(day_of(&app, c), Some(day(2026, 12, 24)));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn group_header_row_is_selectable_and_not_an_agent() {
        let (mut app, base) = app("hdr");
        put(&mut app, "x", None, Priority::None);
        app.select(Node::DayGroup(0, DayGroup::NoDate));
        assert_eq!(
            app.selected_node(),
            Some(Node::DayGroup(0, DayGroup::NoDate))
        );
        assert!(app.selected_instance().is_none());
        assert!(Node::DayGroup(0, DayGroup::NoDate).selectable());
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.message.as_ref().unwrap().0,
            "Select a task (a: new task)"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn review_keys_approve_back_and_open() {
        let (mut app, base) = app("review");
        app.results_dir = base.join("results");
        let sub_parent = put(&mut app, "P", None, Priority::None); // 1
        let sub = tasks::add(&mut app.tasks, "shop", "S", "", Some(sub_parent)).unwrap(); // 2
        let solo = put(&mut app, "Solo", None, Priority::None); // 3
        app.tasks[2].assignee = Some("shop/be/dev".into()); // not running (not even configured)
        app.tasks[2].status = tasks::Status::Review;
        save(&app);
        let st = |a: &App, id| tasks::get(&a.tasks, id).unwrap().clone();
        // Space on a task in review approves it.
        app.select(Node::Task(0, solo));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(st(&app, solo).status, tasks::Status::Done);
        assert!(st(&app, solo).done_at.is_some());
        assert_eq!(
            app.message.as_ref().unwrap(),
            &("Task #3 approved".into(), false)
        );
        // `b` sends the done task back: doing, to be delivered, no running agent to notify.
        press(&mut app, KeyCode::Char('b'));
        let t = st(&app, solo);
        assert_eq!(t.status, tasks::Status::Doing);
        assert!(!t.notified && t.sent_back && t.done_at.is_none());
        assert_eq!(
            app.message.as_ref().unwrap(),
            &(
                "Task #3 sent back (no running agent to notify)".into(),
                false
            )
        );
        assert_eq!(tasks::load(&app.tasks_path).unwrap(), app.tasks);
        // An open task cannot be sent back; nor a task with subtasks; nor an archived one.
        press(&mut app, KeyCode::Char('b'));
        assert!(app.message.as_ref().unwrap().1);
        assert_eq!(st(&app, solo).status, tasks::Status::Doing);
        app.select(Node::Task(0, sub_parent));
        press(&mut app, KeyCode::Char('b'));
        let (m, err) = app.message.clone().unwrap();
        assert!(err && m.contains("subtask"), "{m}");
        app.tasks[2].status = tasks::Status::Done;
        app.tasks[2].archived = true;
        save(&app);
        app.show_archived = true;
        app.select(Node::Task(0, solo));
        press(&mut app, KeyCode::Char('b'));
        assert!(app.message.as_ref().unwrap().1);
        assert!(st(&app, solo).archived && st(&app, solo).status == tasks::Status::Done);
        // A task without an assignee: just the state change.
        app.tasks[2].archived = false;
        app.tasks[2].assignee = None;
        save(&app);
        press(&mut app, KeyCode::Char('b'));
        assert_eq!(
            app.message.as_ref().unwrap().0,
            "Task #3 sent back (no running agent to notify)"
        );
        // Space on a subtask in review approves it; on the parent it is an error.
        app.tasks[1].status = tasks::Status::Review;
        save(&app);
        app.select(Node::Task(0, sub));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(st(&app, sub).status, tasks::Status::Done);
        app.select(Node::Task(0, sub_parent));
        press(&mut app, KeyCode::Char(' '));
        assert!(app.message.as_ref().unwrap().1);
        // `o`: no result yet (no viewer is started); a parent gives an error.
        app.select(Node::Task(0, solo));
        press(&mut app, KeyCode::Char('o'));
        assert_eq!(
            app.message.as_ref().unwrap(),
            &("Task #3 has no result yet".into(), false)
        );
        assert!(app.pending_attach.is_none());
        app.select(Node::Task(0, sub_parent));
        press(&mut app, KeyCode::Char('o'));
        let (m, err) = app.message.clone().unwrap();
        assert!(err && m.contains("subtask"), "{m}");
        // A result file shows up in has_result.
        assert!(!app.has_result(solo));
        tasks::cli_result(&app.tasks_path, &app.results_dir, solo, "done").unwrap();
        assert!(app.has_result(solo));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn config_menu_lists_files_moves_and_reloads_on_save() {
        let (mut app, base) = app("cfgmenu");
        let names: Vec<_> = app.config_files().into_iter().map(|(l, _)| l).collect();
        assert_eq!(names, ["projects", "types", "prompts", "shop"]);
        assert_eq!(app.config_files()[3].1, base.join("shop.toml"));
        press(&mut app, KeyCode::Char('C'));
        assert_eq!(app.config_menu, Some(0));
        press(&mut app, KeyCode::Char('k')); // wraps
        assert_eq!(app.config_menu, Some(3));
        press(&mut app, KeyCode::Down);
        assert_eq!(app.config_menu, Some(0));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.config_menu, None);
        // A saved config file reloads on the next refresh.
        app.reload();
        app.message = None;
        std::thread::sleep(Duration::from_millis(20));
        config::write(
            &base.join("agents.toml"),
            "[[type]]\nname = \"qa\"\nrole = \"y\"\n",
        );
        app.refresh();
        assert_eq!(
            app.message.as_ref().unwrap().0,
            "Config file changed, reloaded"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn history_menu_filters_by_project_until_tab_shows_all() {
        let mut m = HistoryMenu {
            live: vec!["ah-shop-be".into(), "ah-web-fe".into(), "ah-shop-fe".into()],
            prefix: "ah-shop-".into(),
            all: false,
            sel: 0,
        };
        assert_eq!(m.shown(), ["ah-shop-be", "ah-shop-fe"]);
        m.all = true;
        assert_eq!(m.shown().len(), 3);
    }

    #[test]
    fn history_popup_is_empty_until_a_window_was_opened() {
        let (mut app, _base) = app("hist");
        press(&mut app, KeyCode::Char('H'));
        assert!(app.history_menu.is_none());
        app.remember_opened("a");
        app.remember_opened("b");
        app.remember_opened("a");
        assert_eq!(app.history, ["b", "a"], "re-opening moves to the end");
    }

    #[test]
    fn prompt_menu_opens_from_prompts_toml_and_needs_a_running_agent() {
        let (mut app, base) = app("prompts");
        press(&mut app, KeyCode::Char('p'));
        assert!(app.prompt_menu.is_none()); // no file: just a hint
        config::write(
            &base.join("prompts.toml"),
            "[[prompt]]\nname = \"a\"\ntext = \"x\"\n[[prompt]]\nname = \"b\"\ntext = \"y\"\n",
        );
        press(&mut app, KeyCode::Char('p'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.prompt_menu.as_ref().unwrap().1, 1);
        press(&mut app, KeyCode::Enter); // nothing running selected
        assert!(app.message.as_ref().unwrap().1);
        assert!(app.prompt_menu.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn channel_popup_follows_the_selection_and_posts_as_user() {
        let (mut app, base) = app("chanview");
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        press(&mut app, KeyCode::Char('M'));
        assert_eq!(app.channel_view.as_ref().unwrap().channel, "shop");
        press(&mut app, KeyCode::Esc);
        app.select(Node::Repo(0, 0));
        press(&mut app, KeyCode::Char('M'));
        assert_eq!(app.channel_view.as_ref().unwrap().channel, "shop/be");
        press(&mut app, KeyCode::Enter); // empty: nothing
        for ch in "hi @x".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Enter); // unknown tag: error, input kept
        assert!(app.message.as_ref().unwrap().1);
        assert_eq!(app.channel_view.as_ref().unwrap().input, "hi @x");
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        let c = app.channel_view.as_ref().unwrap();
        assert!(c.input.is_empty());
        assert_eq!(c.messages.len(), 1);
        assert_eq!(
            (c.messages[0].from.as_str(), c.messages[0].text.as_str()),
            ("user", "hi")
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.channel_view.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn lazygit_is_opt_in() {
        let (mut app, base) = app("lazygit");
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        app.select(Node::Repo(0, 0));
        press(&mut app, KeyCode::Char('G'));
        let (m, err) = app.message.clone().unwrap();
        assert!(!err && m.contains("off"), "{m}");
        assert!(app.pending_attach.is_none());
        // The Project agents header too.
        app.message = None;
        app.select(Node::Project(0));
        press(&mut app, KeyCode::Char('G'));
        assert!(app.message.as_ref().unwrap().0.contains("off"));
        app.select(Node::Repo(0, 0));
        press(&mut app, KeyCode::Char('S'));
        for _ in 0..6 {
            press(&mut app, KeyCode::Char('k')); // wraps to the last row, then up to lazygit
        }
        assert_eq!(app.settings.as_ref().unwrap().sel, 6);
        press(&mut app, KeyCode::Enter);
        assert!(app.prefs.lazygit);
        assert!(prefs::load().unwrap().lazygit, "saved");
        press(&mut app, KeyCode::Enter);
        assert!(!app.prefs.lazygit);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn settings_open_mode_row_cycles_and_saves() {
        let (mut app, base) = app("open-mode");
        // Never touch the real prefs.json.
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        assert_eq!(app.open_mode(), OpenMode::Popup, "default");
        press(&mut app, KeyCode::Char('S'));
        for _ in 0..8 {
            press(&mut app, KeyCode::Char('k')); // wraps to the last row, then up to open mode
        }
        assert_eq!(app.settings.as_ref().unwrap().sel, 4);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.open_mode(), OpenMode::Window);
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.open_mode(), OpenMode::Pane);
        assert!(app.settings.as_ref().unwrap().editing.is_none());
        let saved = prefs::load_from(&base.join("state/prefs.json")).unwrap();
        assert_eq!(saved.open_mode, Some(OpenMode::Pane));
        // Changing the mode forgets the split pane.
        app.viewer = Some("%9".into());
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.open_mode(), OpenMode::Side);
        assert!(!app.viewer_open());
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.open_mode(), OpenMode::Popup);
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn mouse_click_selects_row_and_wheel_moves() {
        let (mut app, base) = app("mouse");
        let click = |app: &mut App, column, row| {
            app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        // One list at (0,1) 20x10 whose rows start at index 0; a tab at (0,0) 5x1.
        *app.hits.borrow_mut() = Hits {
            lists: vec![(Rect::new(0, 1, 20, 10), 0, app.rows().len(), 0)],
        };
        let target = app.rows().iter().rposition(|n| n.selectable()).unwrap();
        click(&mut app, 3, 2 + target as u16); // border at y=1, first row at y=2
        assert_eq!(app.selected, target);
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 3,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        assert_ne!(app.selected, target);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn follow_only_in_pane_mode() {
        let (mut app, base) = app("follow-mode");
        app.viewer = Some("%9".into());
        app.prefs.open_mode = Some(OpenMode::Popup);
        app.follow(); // would try tmux (an error in tests) if it did anything
        assert!(app.message.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn settings_viewer_row_validates_and_cancels() {
        let (mut app, base) = app("viewer-setting");
        press(&mut app, KeyCode::Char('S'));
        for _ in 0..3 {
            press(&mut app, KeyCode::Char('j'));
        }
        assert_eq!(app.settings.as_ref().unwrap().sel, 3);
        for _ in 0..9 {
            press(&mut app, KeyCode::Char('j')); // 4..11, wraps to the first row
        }
        assert_eq!(app.settings.as_ref().unwrap().sel, 0);
        for _ in 0..9 {
            press(&mut app, KeyCode::Char('k')); // and back to the viewer
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.settings.as_ref().unwrap().editing.as_deref(), Some(""));
        type_str(&mut app, "no-such-viewer-xyz");
        press(&mut app, KeyCode::Enter);
        // An unknown command is refused and kept for fixing; nothing is saved.
        let (m, err) = app.message.clone().unwrap();
        assert!(err && m.contains("viewer not found"), "{m}");
        assert!(app.settings.as_ref().unwrap().editing.is_some());
        assert_eq!(app.prefs.viewer, None);
        press(&mut app, KeyCode::Esc);
        assert!(app.settings.as_ref().unwrap().editing.is_none());
        press(&mut app, KeyCode::Esc);
        assert!(app.settings.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    fn task_ids(a: &App) -> Vec<u32> {
        a.rows()
            .iter()
            .filter_map(|n| match n {
                Node::Task(_, id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn deps_popup_toggle_save_and_cycle_error() {
        let (mut app, base) = app("deps");
        let a = put(&mut app, "A", None, Priority::None); // 1
        let b = put(&mut app, "B", None, Priority::None); // 2
        let c = put(&mut app, "C", None, Priority::None); // 3
        let sub = tasks::add(&mut app.tasks, "shop", "S", "", Some(a)).unwrap(); // 4
        tasks::add(&mut app.tasks, "other", "X", "", None).unwrap(); // 5
        save(&app);
        // A subtask: message, no popup.
        app.select(Node::Task(0, sub));
        press(&mut app, KeyCode::Char('D'));
        assert!(app.deps_form.is_none() && app.message.as_ref().unwrap().1);
        // On a non-task row too.
        app.select(Node::TasksHeader(0));
        press(&mut app, KeyCode::Char('D'));
        assert!(app.deps_form.is_none());
        // B depends on A and C: the popup lists the other top-level tasks only.
        app.select(Node::Task(0, b));
        press(&mut app, KeyCode::Char('D'));
        assert_eq!(app.deps_form.as_ref().unwrap().items, [a, c]);
        press(&mut app, KeyCode::Char(' ')); // A
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char(' ')); // C
        press(&mut app, KeyCode::Char(' ')); // C off
        press(&mut app, KeyCode::Char('k'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char(' ')); // C on
        press(&mut app, KeyCode::Enter);
        assert!(app.deps_form.is_none());
        assert_eq!(tasks::get(&app.tasks, b).unwrap().blocked_by, [a, c]);
        assert_eq!(tasks::load(&app.tasks_path).unwrap(), app.tasks);
        // Prechecked on reopening; Esc changes nothing.
        press(&mut app, KeyCode::Char('D'));
        assert_eq!(app.deps_form.as_ref().unwrap().checked.len(), 2);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Esc);
        assert_eq!(tasks::get(&app.tasks, b).unwrap().blocked_by, [a, c]);
        // A depends on B: a cycle, the popup stays open with the message.
        app.select(Node::Task(0, a));
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char(' ')); // B (first item)
        press(&mut app, KeyCode::Enter);
        assert!(app.deps_form.is_some());
        let (m, is_err) = app.message.clone().unwrap();
        assert!(is_err && m.contains("cycle"), "{m}");
        assert!(tasks::get(&app.tasks, a).unwrap().blocked_by.is_empty());
        press(&mut app, KeyCode::Char(' ')); // B off
        press(&mut app, KeyCode::Enter); // saves an empty list
        assert!(app.deps_form.is_none());
        // Clearing works.
        app.select(Node::Task(0, b));
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Enter);
        assert!(tasks::get(&app.tasks, b).unwrap().blocked_by.is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn blocked_task_cannot_be_assigned_from_the_popup() {
        let (mut app, base) = app("blocked-assign");
        let a = put(&mut app, "A", None, Priority::None);
        let b = put(&mut app, "B", None, Priority::None);
        tasks::set_blocked_by(&mut app.tasks, b, vec![a]).unwrap();
        save(&app);
        app.select(Node::Task(0, b));
        press(&mut app, KeyCode::Char('@'));
        assert!(app.assigning.is_none());
        assert_eq!(
            app.message.as_ref().unwrap(),
            &("task #2 is blocked by #1 (not done yet)".to_string(), true)
        );
        // The check is repeated on the fresh file before anything is started.
        assert!(app.task_prompt(b).is_err());
        assert!(app.task_prompt(a).is_ok());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn filter_popup_rows_counts_and_esc() {
        let (mut app, base) = app("filter");
        let t = day(2026, 12, 5);
        let a = put(&mut app, "Alpha", Some(t), Priority::High); // 1
        let a1 = tasks::add(&mut app.tasks, "shop", "login form", "", Some(a)).unwrap(); // 2
        let a2 = tasks::add(&mut app.tasks, "shop", "logout", "", Some(a)).unwrap(); // 3
        let b = put(&mut app, "Beta", Some(t), Priority::None); // 4
        let c = put(&mut app, "Gamma", None, Priority::None); // 5
        tasks::set_status(&mut app.tasks, c, Status::Done, 0).unwrap();
        save(&app);
        assert_eq!(task_ids(&app), [a, a1, a2, b, c]);
        app.select(Node::Task(0, b));
        // A bad filter keeps the popup and the old filter.
        press(&mut app, KeyCode::Char('/'));
        assert!(app.filter_form.is_some());
        type_str(&mut app, "is:wat");
        press(&mut app, KeyCode::Enter);
        assert!(app.filter_form.is_some() && app.filter.is_empty());
        assert!(app.message.as_ref().unwrap().1);
        for _ in 0.."is:wat".len() {
            press(&mut app, KeyCode::Backspace);
        }
        // A subtask match shows its parent with only the matching subtask.
        type_str(&mut app, "LOGIN");
        press(&mut app, KeyCode::Enter);
        assert!(app.filter_form.is_none() && app.filter == "LOGIN");
        assert_eq!(task_ids(&app), [a, a1]);
        assert_eq!(app.day_group_view(0, DayGroup::Day(t)), (false, 1));
        assert!(!app.rows().contains(&Node::DayGroup(0, DayGroup::NoDate)));
        // The parent itself matches: all its subtasks show. The filter survives a tab switch.
        press(&mut app, KeyCode::Char('/'));
        assert_eq!(
            app.filter_form.as_ref().unwrap().input,
            "LOGIN",
            "prefilled"
        );
        for _ in 0..5 {
            press(&mut app, KeyCode::Backspace);
        }
        type_str(&mut app, "alpha !high");
        press(&mut app, KeyCode::Enter);
        assert_eq!(task_ids(&app), [a, a1, a2]);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.filter, "alpha !high");
        // Archived tasks and the filter work together.
        app.tab = 0;
        press(&mut app, KeyCode::Char('/'));
        for _ in 0.."alpha !high".len() {
            press(&mut app, KeyCode::Backspace);
        }
        type_str(&mut app, "is:done");
        press(&mut app, KeyCode::Enter);
        assert_eq!(task_ids(&app), [c]);
        assert_eq!(
            app.rows().last(),
            Some(&Node::Task(0, c)),
            "no empty group headers"
        );
        app.select(Node::Task(0, c));
        press(&mut app, KeyCode::Char('A'));
        assert!(task_ids(&app).is_empty());
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(task_ids(&app), [c]);
        press(&mut app, KeyCode::Char('v'));
        // Esc clears the filter first and does not quit; the next Esc quits.
        press(&mut app, KeyCode::Esc);
        assert!(!app.quit && app.filter.is_empty());
        assert_eq!(app.message.as_ref().unwrap().0, "Filter cleared");
        assert_eq!(task_ids(&app), [a, a1, a2, b]);
        press(&mut app, KeyCode::Esc);
        assert!(app.quit);
        // Empty Enter clears too; `q` quits even with a filter.
        app.quit = false;
        app.filter = "x".into();
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        assert!(app.filter.is_empty() && app.message.as_ref().unwrap().0 == "Filter cleared");
        app.filter = "x".into();
        press(&mut app, KeyCode::Char('q'));
        assert!(app.quit);
        // Esc in a popup only cancels it.
        app.quit = false;
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Esc);
        assert!(app.filter_form.is_none() && !app.quit && app.filter == "x");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Like `app`, with agent `shop/be/dev` stored and the state dir under the temp base.
    fn app_with_agent(tag: &str) -> (App, PathBuf) {
        let (mut app, base) = app(tag);
        let state = base.join("state");
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(state.clone()));
        config::write(
            &state.join("agents.json"),
            r#"[{"name":"dev","type":"dev","project":"shop","repo":"be","prompt":"first"}]"#,
        );
        app.config = Some(
            Config::load_with(&base.join("projects.toml"), &state.join("agents.json")).unwrap(),
        );
        (app, base)
    }

    fn select_node(app: &mut App, n: Node) {
        app.selected = app.rows().iter().position(|&r| r == n).expect("row exists");
    }

    #[test]
    fn fresh_key_on_a_stopped_agent_forgets_the_session_without_asking() {
        let (mut app, base) = app_with_agent("fresh-stopped");
        let sj = base.join("state/shop/be/dev/session.json");
        config::write(&sj, r#"{"session_id":"s1"}"#);
        select_node(&mut app, Node::Agent(0, 0, 0));
        press(&mut app, KeyCode::Char('F'));
        assert!(app.confirm_fresh.is_none(), "no confirmation when stopped");
        assert!(!sj.exists(), "saved session forgotten");
        // (tmux is disabled in tests, so the start itself fails after the session was forgotten)
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn fresh_key_on_a_running_agent_asks_first() {
        let (mut app, base) = app_with_agent("fresh-running");
        let sj = base.join("state/shop/be/dev/session.json");
        config::write(&sj, r#"{"session_id":"s1"}"#);
        app.running.insert("agenthome-shop-be-dev".into());
        select_node(&mut app, Node::Agent(0, 0, 0));
        press(&mut app, KeyCode::Char('F'));
        assert_eq!(
            app.message.as_ref().map(|(m, _)| m.as_str()),
            Some("Restart 'shop/be/dev' with a fresh conversation? (y/n)")
        );
        assert_eq!(app.confirm_fresh.as_deref(), Some("shop/be/dev"));
        assert!(sj.exists());
        press(&mut app, KeyCode::Char('n'));
        assert!(
            app.confirm_fresh.is_none() && sj.exists(),
            "n cancels, nothing forgotten"
        );
        press(&mut app, KeyCode::Char('F'));
        press(&mut app, KeyCode::Char('Q'));
        assert!(
            app.confirm_fresh.is_none() && sj.exists(),
            "any other key cancels too"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stopped_instance_with_a_saved_session_is_listed_and_forgotten_by_d() {
        let (mut app, base) = app_with_agent("forget");
        let dir = base.join("state/shop/be/dev~2");
        config::write(&dir.join("session.json"), r#"{"session_id":"s2"}"#);
        config::write(&dir.join("status"), "idle");
        let inst = Node::Instance(0, 0, 0, 2);
        assert!(app.rows().contains(&inst));
        assert_eq!(
            app.states(&app.config.as_ref().unwrap().projects[0].repos[0].agents[0])
                .len(),
            2
        );

        // running instance: `d` stops it (the saved session is kept)
        app.running.insert("agenthome-shop-be-dev~2".into());
        select_node(&mut app, inst);
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.confirm_stop.as_deref(), Some("shop/be/dev~2"));
        assert!(app.confirm_forget.is_none());
        press(&mut app, KeyCode::Char('n'));
        app.running.clear();

        // stopped instance: `d` asks, n keeps, y forgets and the row disappears
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(
            app.message.as_ref().map(|(m, _)| m.as_str()),
            Some("Forget saved session of 'shop/be/dev~2'? (y/n)")
        );
        assert_eq!(app.confirm_forget.as_deref(), Some("shop/be/dev~2"));
        press(&mut app, KeyCode::Char('n'));
        assert!(dir.join("session.json").exists() && app.rows().contains(&inst));
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('y'));
        assert!(
            !dir.exists(),
            "session and state files and the dir are gone"
        );
        assert!(!app.rows().contains(&inst));
        assert!(app.selected_node().is_some_and(|n| n.selectable()));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn deleting_an_agent_cleans_its_saved_sessions() {
        let (mut app, base) = app_with_agent("del-clean");
        let state = base.join("state/shop/be");
        for d in ["dev", "dev~2", "dev~3"] {
            config::write(&state.join(d).join("session.json"), r#"{"session_id":"s"}"#);
        }
        config::write(&state.join("other/session.json"), r#"{"session_id":"o"}"#);
        select_node(&mut app, Node::Agent(0, 0, 0));
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('y'));
        for d in ["dev", "dev~2", "dev~3"] {
            assert!(!state.join(d).exists(), "{d}");
        }
        assert!(
            state.join("other/session.json").exists(),
            "other agents are untouched"
        );
        assert!(app.config.as_ref().unwrap().agents().next().is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn worktree_checkbox_merge_approval_and_diff_key() {
        let (mut app, base) = app("worktree");
        app.selected = 3; // Tasks header
        press(&mut app, KeyCode::Char('a'));
        type_str(&mut app, "Wt");
        press(&mut app, KeyCode::Tab); // description
        press(&mut app, KeyCode::Tab); // checkbox
        assert!(app.task_form.as_ref().unwrap().field == TaskField::Worktree);
        type_str(&mut app, "x"); // ignored
        press(&mut app, KeyCode::Char(' '));
        assert!(app.task_form.as_ref().unwrap().worktree);
        press(&mut app, KeyCode::BackTab); // Shift+Tab: description
        assert!(app.task_form.as_ref().unwrap().field == TaskField::Description);
        press(&mut app, KeyCode::Tab); // checkbox
        press(&mut app, KeyCode::Tab); // back to the title
        assert!(app.task_form.as_ref().unwrap().field == TaskField::Title);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Enter); // saves from the checkbox
        press(&mut app, KeyCode::Esc); // leave unassigned
        let t = app.tasks[0].clone();
        assert!(t.worktree && t.wt.is_none() && t.title == "Wt");
        // A project-level agent has no repo: the worktree cannot be made.
        let e = app
            .prepare_worktree(1, "shop/lead")
            .unwrap_err()
            .to_string();
        assert!(e.contains("repo-level agent"), "{e}");
        // `w` without a worktree: just a message.
        app.select(Node::Task(0, 1));
        press(&mut app, KeyCode::Char('w'));
        assert!(app.message.as_ref().unwrap().0.contains("no open worktree"));
        // A task in merge: Space approves the merge (doing, flagged), `b` would send it back.
        app.tasks[0].wt = Some(tasks::Worktree {
            path: base.join("be-wt/task-1"),
            repo: base.join("be"),
            base: "main".into(),
        });
        app.tasks[0].status = Status::Merge;
        app.tasks[0].assignee = Some("shop/be/dev".into());
        save(&app);
        press(&mut app, KeyCode::Char(' '));
        let t = tasks::get(&app.tasks, 1).unwrap();
        assert!(t.status == Status::Doing && t.merging && !t.notified);
        assert_eq!(
            app.message.as_ref().unwrap(),
            &(
                "Task #1 approved for merge (no running agent to notify)".into(),
                false
            )
        );
        assert!(merge_wake_line(1, "Wt").contains("approved for merge"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn settings_diff_row_validates() {
        let (mut app, base) = app("diff-setting");
        press(&mut app, KeyCode::Char('S'));
        for _ in 0..7 {
            press(&mut app, KeyCode::Char('k')); // wraps to the last row, then up to the diff command
        }
        assert_eq!(app.settings.as_ref().unwrap().sel, 5);
        press(&mut app, KeyCode::Enter);
        type_str(&mut app, "no-such-differ-xyz");
        press(&mut app, KeyCode::Enter);
        let (m, err) = app.message.clone().unwrap();
        assert!(err && m.contains("diff command not found"), "{m}");
        assert_eq!(app.prefs.diff, None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn settings_idle_stop_toggles_and_minutes_validate() {
        let (mut app, base) = app("idle-setting");
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        press(&mut app, KeyCode::Char('S'));
        press(&mut app, KeyCode::Char('k')); // wraps to the last row: RAM start guard
        assert_eq!(app.settings.as_ref().unwrap().sel, 11);
        press(&mut app, KeyCode::Char(' '));
        assert!(app.prefs.mem_block && prefs::load().unwrap().mem_block);
        press(&mut app, KeyCode::Char('k')); // RAM threshold
        assert_eq!(app.settings.as_ref().unwrap().sel, 10);
        press(&mut app, KeyCode::Enter);
        type_str(&mut app, "0");
        press(&mut app, KeyCode::Enter);
        assert!(app.message.clone().unwrap().1, "850 is rejected");
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        assert_eq!(prefs::load().unwrap().mem_percent, Some(8), "saved");
        press(&mut app, KeyCode::Char('k')); // RAM on/off
        press(&mut app, KeyCode::Char(' '));
        assert!(app.prefs.mem_stop && prefs::load().unwrap().mem_stop);
        press(&mut app, KeyCode::Char('k')); // idle minutes
        assert_eq!(app.settings.as_ref().unwrap().sel, 8);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.settings.as_ref().unwrap().editing.as_deref(),
            Some("30")
        );
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        type_str(&mut app, "0");
        press(&mut app, KeyCode::Enter);
        assert!(app.message.clone().unwrap().1, "0 is rejected");
        assert_eq!(app.prefs.idle_minutes, None);
        press(&mut app, KeyCode::Backspace);
        type_str(&mut app, "45");
        press(&mut app, KeyCode::Enter);
        assert_eq!(prefs::load().unwrap().idle_minutes, Some(45), "saved");
        press(&mut app, KeyCode::Char('k')); // the on/off row
        press(&mut app, KeyCode::Char(' '));
        assert!(app.prefs.idle_stop && prefs::load().unwrap().idle_stop);
        press(&mut app, KeyCode::Char(' '));
        assert!(!app.prefs.idle_stop);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
