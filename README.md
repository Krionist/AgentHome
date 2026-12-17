# AgentHome

A Rust TUI for managing predefined Claude Code agents. Each agent has its own
role, MCP servers, skills and working directory, and runs in its own tmux session.

## Config layout

```
~/.config/agenthome/projects.toml     [settings], [[project]]
  └─ <project>.toml                   optional `path`, [[repo]] list (name + path)
~/.config/agenthome/agents.toml       [[type]] agent types, [mcp.*], [skills]
~/.config/agenthome/prompts.toml      optional `[[prompt]]` name + text, predefined prompts (`p` on an agent in the TUI)
~/.local/state/agenthome/agents.json  created agents (type + project [+ repo] + name), managed by the program
```

Create an agent in the TUI (`a` on a repo: type, name, first prompt like `claude "prompt"`; the prompt may be empty), or from the CLI:
`agenthome add shop/backend --type dev [--name x]`; delete: `d` / `agenthome rm shop/backend/dev`.
`E` opens `agents.toml` in the editor (press `Ctrl+R` after saving).

**Project-level agents** belong to a project, not to a repo (e.g. a coordinator or reviewer across repos).
Create one with `a` on the `Project agents` header (or on a project-level agent) in the TUI, or `agenthome add shop --type dev`;
the id is `project/agent` (repo-level: `project/repo/agent`), the tmux session `agenthome-project-agent`.
Their working directory is the project's `path` (optional top-level key of the project file, relative to it, `~` allowed).
Without `path`: the repo's directory for one repo, the nearest common parent directory of the repos for several, the
project file's directory without repos. Every existing repo directory outside the working directory is passed with `--add-dir`.
Agent names are unique within their scope (project or repo).

Relative paths: the project file is relative to `projects.toml`, repos to the project file, and `role_file` and
skills to `agents.toml`. The agent id is `project/repo/agent`, the tmux session
name is `agenthome-project-repo-agent`; the working directory is the repo path (project-level agents: see above).
Examples: `examples/projects.toml`, `examples/project.toml`, `examples/agents.toml`.

## Requirements

- tmux 3.x
- Claude Code (`--append-system-prompt`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`)
- Linux / macOS, Rust 1.85+ (edition 2024)

## Installation

```sh
cargo install --path .
agenthome        # first run creates the default config, then edit it (`C` in the TUI)
```

On first run (any command, default config location only) AgentHome writes the missing files of
`defaults/` to `~/.config/agenthome/`: `projects.toml` (settings, commented project example), `agents.toml`
(types `dev`, `reviewer`, `planner`, `tester`, `docs`, `quick`, `ask`, `orchestrator`, every type key documented, a few
MCP servers) and `prompts.toml`. Existing files are never overwritten; with `--config` nothing is generated.

## Usage

```
agenthome                       # TUI
agenthome add shop/backend --type dev [--name x] [--prompt "..."]   # new agent for the repo
agenthome add shop --type dev          # project-level agent (id shop/dev)
agenthome rm shop/backend/dev           # delete an agent (stops it)
agenthome list                          # projects, repos, agents with state and errors
agenthome start shop/backend/dev        # start in tmux
agenthome start shop/backend/dev --dry-run   # only print the claude command
agenthome start shop/backend/dev --fresh     # forget the saved session, start a new conversation
agenthome spawn shop/backend/dev        # new instance: shop/backend/dev~2, ~3, …
agenthome stop shop/backend/dev~2       # the other commands accept an instance too (~N)
agenthome attach shop/backend/dev
agenthome edit shop/backend/dev         # editor in the agent's directory
agenthome channel show shop/be          # channel members with state, last 50 messages
agenthome channel post shop/be "hi @dev"   # post as `user` (@dev is woken or started)
agenthome --config <projects.toml> ...  # another config
```

TUI keys: `j`/`k` or arrows move, `P` picks the project (in the picker `a` adds a project, `r` a repo to the selected project: directory, then name, defaulting to the folder name; a new project gets its project file at `projects/<name>.toml` next to `projects.toml`, with `path` set to the directory; repos are written with absolute paths; `R` adds a repo to the current project directly, starting from the project's directory), `Tab`/`Shift+Tab` jump between the sections (Project agents, Repos, Tasks), `h`/`l` (←/→) collapse/expand (`Space` toggles), `Enter` on the
`Project agents` header or a repo opens the editor (`[settings] editor` in `projects.toml`), on an agent attaches (starting it first if not running), `s` start, `x` stop (y/n), `c` type `/clear` into the agent (when idle) and attach, `n` new instance of the selected agent, `r` restart
(re-reading the config; resumes the saved conversation), `F` fresh start (forget the saved conversation), `a` new agent for the project (on the `Project agents` header or a project-level agent) or the repo, `d` delete agent, or stop a running instance / forget a stopped one (y/n), `G` lazygit in the repo, or on the `Project agents` header / a project-level agent in the project's working directory (opt-in, see Settings), `E` edit agents.toml, `C` config file menu, `p` (on an agent) predefined prompts popup (Enter types one into the selected running agent), `M` channel popup (see Channels), `P` project picker: Enter also jumps to the project's last opened window (if still running), `H` history of the windows opened this run (of the current project, `Tab`: all projects; Enter jumps back), `Ctrl+R` reload config, `S` settings, `?` key help popup, `q` quit.
Each tab starts with a `Project agents` section header (working directory folder, running count of the project-level agents),
followed by those agents, then a `Repos` header and the repos with their agents. The `Project agents` header cannot be
collapsed; the `Repos` header is not selectable (navigation skips it).
In popups with several fields (new agent, new/edit task, assign → new agent, new project/repo) `Tab` / `Shift+Tab` move between the fields. Path fields (project/repo directory, config file in `S`) complete on `Tab` like a shell: the common prefix is filled in, several matches are listed under the field, and `Tab` moves on only when there is nothing left to complete.
In the list popups (project picker `P`, config files `C`, prompts `p`, task dependencies `D`, assign `@`) `/` searches like in vim: type a pattern (case-insensitive; the selection follows the first match), `Enter` keeps it, `Esc` cancels, `n` / `N` jump to the next / previous match. In the main view `/` is still the task filter.
Agents keep running on quit; the TUI finds them again when restarted.

Attaching (inside tmux, by the **Open mode** setting, `S`; default `popup`). The same mode applies to agents
(`Enter`, `n`, start after creating), the editor (`Enter` on a repo/project, `E`) and the Markdown viewer (`o`):
- **popup:** a floating window (92% of the screen) over the TUI with a nested tmux client. Close it with
  `<prefix> d` (detach; the prefix is your tmux `prefix`, e.g. `C-a`); the title shows it. The TUI cannot be used while
  the popup is open, and it is redrawn when the popup closes.
- **window:** a new tmux window `ah:<session>` in the TUI's own tmux session, full screen (an existing one is reused).
  Return with the normal tmux window keys; the status line tells which (`<prefix> <window index>` or `<prefix> w`).
  The window closes by itself when the agent stops or you detach. Needs tmux window management; no key bindings are added.
- **pane:** a pane below the TUI (60%, nested client) and focus moves there. `Enter` on another agent switches
  within the same pane; with the pane open, `j`/`k` follows the selected running agent (focus stays in the TUI).
  Switch focus: `prefix ↑/↓`. While the pane is open, the TUI hides the details panel and key help to save space.
  Stopping the agent closes the pane.
- **side:** like pane, but the pane opens right of the TUI (60% width). Switch focus: `prefix ←/→`.
- **outside tmux:** the TUI suspends itself and returns after `prefix d` (detach); the mode does not matter.

## Theme

On Omarchy the TUI takes its colors from the current theme
(`$XDG_STATE_HOME/omarchy/current/theme/colors.toml`, default `~/.local/state/...`) and follows theme
switches live. Missing keys, or no Omarchy, fall back to the built-in dark palette.

## Git status

Project and repo rows show the git state of their directory next to the folder name, refreshed every
10 s in the background: `●N` uncommitted paths (changed, staged or untracked), `↑N` commits to push, `↓N`
commits to pull. Zeros are hidden. AgentHome never fetches, so `↓` is only as fresh as your last fetch.

## Settings

`S` in the TUI opens the settings popup (j/k move, Enter/Space change, Esc close). Values are stored in
`~/.local/state/agenthome/prefs.json` (`$XDG_STATE_HOME`); your `projects.toml` is never modified.

- **Config file**: path of `projects.toml`. Priority: `--config` > this setting > `~/.config/agenthome/projects.toml`.
  The new file is validated before it is saved; empty input restores the default.
- **Use Headroom**: starts agents as `headroom wrap claude -- <args>` (the `claude_bin` setting is ignored then).
  Greyed out when `headroom` is not on `PATH`. If it is enabled but missing, plain claude starts and
  `headroom not found, starting plain claude` is shown (TUI status line / CLI stderr).
- **Editor command**: editor used by `Enter` on a repo and `E`. Overrides `[settings] editor` of `projects.toml`
  (default `nvim`); the first word must be on `PATH` or an existing executable, otherwise it is not saved.
  Empty input restores the `projects.toml` value. Applies immediately.
- **Markdown viewer**: opens a task's result (`o` on a task). Empty = automatic: the first of `glow`, `mdcat`,
  `bat`, `less` found on `PATH`. Same validation as the editor command; applies immediately; stored as `viewer`
  in `prefs.json` (left out when unset). See Tasks below.

- **Diff command**: shows a worktree task's diff (`w` on a task). Empty = `git diff` in a pager. `{base}` / `{branch}`
  placeholders, else `base...branch` is appended; same validation as the editor command; applies immediately; stored as
  `diff` in `prefs.json` (left out when unset). See Worktrees below.
- **Open mode**: `popup` (default), `window`, `pane` or `side`, see Attaching above. Enter/Space cycles
  popup, window, pane, side; applies immediately; stored as `open_mode` in `prefs.json` (left out when unset).
  Changing the mode closes an open split pane.
- **Lazygit**: off by default. When on, `G` on a repo opens `lazygit` in the repo's directory, in the open mode
  (own tmux session `<prefix>-<project>-<repo>-git`, ends with lazygit). On the `Project agents` header or a
  project-level agent it opens in the project agents' working directory (session `<prefix>-<project>-git`). Off or `lazygit` not on `PATH`: a message
  explains it. Enter/Space toggles; stored as `lazygit` in `prefs.json` (left out when off).
- **Stop idle agents**: off by default. When on, the TUI stops a running agent instance (its tmux session) that has
  been idle or done for longer than **Idle minutes** (default 30) and has no attached client; the next tag or task
  starts it again with `--resume`. Works only while the TUI runs. Stored as `idle_stop` / `idle_minutes` in `prefs.json`.
- **Stop on high RAM**: off by default. When on and system RAM use (`MemTotal - MemAvailable` from `/proc/meminfo`)
  reaches **RAM threshold %** (default 85), the TUI stops the idle/done, unattached instance that has waited longest,
  one per refresh until use drops below the threshold. Working agents are never stopped. Works only while the TUI
  runs. Stored as `mem_stop` / `mem_percent` in `prefs.json`.
- **Refuse MCP agent starts on high RAM**: off by default. When on and RAM use is at or above **RAM threshold %**,
  the MCP `create_agent` tool creates the agent but does not start it, and an agent's channel tag does not start a
  stopped agent (the post itself goes through). Starts from the TUI and the CLI are not blocked. Works without the
  TUI. Stored as `mem_block` in `prefs.json`.

Headroom applies to agents started afterwards; running agents are not touched.

## What the agent gets at launch

| What | How |
|---|---|
| Role | `--append-system-prompt "<role>"`, plus a paragraph about its id and channels |
| MCP | generated `mcp.json` → `--mcp-config=<file>` (+ `--strict-mcp-config` if `strict_mcp = true`, the default); always contains `agenthome-channel` |
| Skills | generated plugin dir with symlinks under `skills/` → `--plugin-dir <dir>` |
| Working dir | `tmux new-session -c <workdir>` |
| Other | `--model`, `--permission-mode`, `-n <name>`, `extra_args` |
| Status | generated `settings.json` with hooks → `--settings <file>` |

## MCP server

`agenthome mcp` is an MCP server (stdio, JSON-RPC 2.0) that lets a Claude Code agent manage AgentHome
agents and tasks. The config (and `--config`, prefs) is reloaded on every tool call; the TUI picks up the changes
automatically.

| Tool | What it does |
|---|---|
| `list_repos` | Projects as `project  <working dir>`, then their repos as `project/repo  <path>` |
| `list_agent_types` | Agent types with the first line of their role |
| `list_agents` | All agents/instances with state, task, activity |
| `agent_status` | Details of one agent or instance (`p/r/agent[~N]` or `p/agent[~N]`) |
| `create_agent` | New agent: `repo` (`project/repo`, or just `project` for a project-level agent), `type`, optional `name`, `prompt`, `start` (default true) |
| `stop_agent` | Stops an instance (`~N`) or all running instances of an agent |
| `delete_agent` | Stops all instances and deletes the agent |
| `list_tasks` | Tasks by day like `agenthome task list`; optional `project`, `all` (with archived) |
| `show_task` | A task's full text like `agenthome task show <id>` |
| `add_task` | New unassigned task: `project`, `title`, optional `description`, `parent` (subtask), `day`, `priority`; the user assigns it in the TUI |

Opt-in: define `[mcp.agenthome]` (`command = "agenthome"`, `args = ["mcp"]`; add `"--config", "<path>"` if
the TUI uses a custom config) in `agents.toml` and list `"agenthome"` in the `mcp` of the types that may
use it (see the `orchestrator` type in `examples/agents.toml`).

Security: an agent created through MCP starts with its type's `permission_mode` and with the prompt the
calling agent wrote. Claude Code asks you to approve the tool calls themselves.

## Channels

Agents talk to each other on channels. There are four kinds, and membership is automatic (no joining):

| Channel | Members |
|---|---|
| `global` | every agent of every project (names can clash across projects: tag with the full id `@shop/be/dev`; a project named `global` is shadowed) |
| `shop` | every agent of project `shop` (project-level and repo-level) |
| `shop/be` | the agents of repo `be` |
| `task-12` | the assignees of task #12 and of its subtasks (a subtask uses its parent's channel) |

Only the first instance of an agent is a member (`~N` instances may post). Messages are stored append-only in
`~/.local/state/agenthome/channels/<channel, / as __>.jsonl` (`$XDG_STATE_HOME`).

**MCP.** Every agent gets the `agenthome-channel` server in its `mcp.json` (`agenthome mcp --channel --config <abs path>`,
with `AGENTHOME_AGENT=<instance id>` in its env, which is how the server knows who is talking). It has only the
channel tools, and they are pre-approved in the generated `settings.json` (`mcp__agenthome-channel`), so posting
never asks for approval. The role gets a paragraph naming the agent's id and channels.

| Tool | What it does |
|---|---|
| `channel_list` | My channels (global, project, repo, one per open task assigned to me) with unread counts |
| `channel_members` | Members of a channel with state, task and activity |
| `channel_read` | Unread messages (marks them read); `all`: the last 50 |
| `channel_post` | Post `text`; `@name` / `@project/repo/name` / `@all` tag agents |

`channel` is optional (`#` allowed): the default is the agent's repo channel, or its project channel for a project-level agent.

**Tags.** `@name` matches the name of a member of that channel; when the name is not unique on it (e.g. two `dev`s on
a project channel) the full id is needed. An unknown or ambiguous tag is an error and nothing is posted. The sender
is never tagged, not even by `@all`. A tagged agent:

- **stopped:** is started with the message as its first prompt (the saved session is resumed);
- **idle / done:** gets the line `#shop/be: <from> tagged you: <first line>` typed in, and the full message
  through the hook;
- **working / blocked:** gets the full message at its next step (hook, like a task; no keystrokes, as it may be
  showing an approval prompt).

Untagged posts wake nobody. The hook only adds `unread messages on #shop 2, ...` when an unread count changes,
and the agent reads them with `channel_read` if it wants. The inbox of tagged messages and the read cursors live in
the agent's state dir (`inbox.jsonl`, `channels.json`). Agents started before this feature have neither the MCP
server nor these hooks: restart them.

**TUI.** `M` opens the channel of the selected row (`Tab` switches to `global` and back): a task's channel on a task, the repo's on a repo or its
agent, otherwise the project's. Members with their state are on the left, the messages on the right (newest at
the bottom; `↑`/`↓`, `PgUp`/`PgDn` scroll); type and `Enter` posts as `user`, so your tags wake or start agents
too. `Esc` closes. **CLI:** `agenthome channel show|post`.

## Tasks

Each project tab has a third section, `── Tasks ──`, below the project agents and the repos. Tasks live in
`~/.local/state/agenthome/tasks.json` (`$XDG_STATE_HOME`); the TUI reloads the file when it changes.

A task has a title, an optional description and a status (todo / doing / review / merge / done). A top-level task can
have subtasks (two levels at most). A task with subtasks shows `done/total` (only done subtasks count) and its
status follows its subtasks (any doing: doing; else any in review: review; else all done: done; some done:
doing); only leaf tasks are toggled. `@` on a parent assigns all its open, unassigned subtasks to the chosen agent (it starts with the first, the rest arrive via the hook).
Marks: `[ ]` todo, `[~]` doing, `[?]` review (magenta), `[M]` merge (blue), `[x]` done; the assignee is shown dimmed after the title, and an agent's row
shows `#<id>` for its unfinished assigned task.

| Key (on a task row) | Action |
|---|---|
| `a` | New subtask (on a subtask: a sibling); on the Tasks header: new top-level task for today; on a day group header: new top-level task on that day (Overdue: today, No date: no day). Title, then description (optional) |
| `Enter` | Edit title and description |
| `Space` | Toggle done (leaf tasks); a task in review: approve it (done); in merge: approve the merge (see Worktrees below) |
| `w` | Worktree task: show the diff of its branch against main (see Worktrees below) |
| `b` | Send a task in review, merge or done back to its agent (doing again, see Review below) |
| `o` | Open the task's Markdown result in the viewer (`Task #<id> has no result yet` if there is none) |
| `h` / `l` | Collapse / expand the subtasks |
| `@` | Assign to an agent |
| `d` | Delete with its subtasks (y/n) |
| `A` | Archive a done top-level task (archived: restore it); on the Tasks header: archive all done tasks of the project |
| `v` | Show / hide archived tasks |
| `t` | Move the task to today |
| `m` | Move the task to another day: popup with one text field (prefilled with the current day; typing replaces it), `Enter` applies, an invalid day keeps the popup open with the error, `Esc` cancels |
| `>` / `<` | Move the task one day later / earlier (a task without a day counts from today) |
| `p` | Cycle the priority: none, `!` low, `!!` med, `!!!` high |
| `D` | Set what the task depends on (top-level tasks, see Dependencies below) |
| `/` | Filter / search the tasks (see Filter below) |

`t`, `m`, `>`, `<` and `p` work on top-level tasks only; a subtask follows its parent's day and priority
(on a subtask they report "use the parent task"). After a change the selection follows the task to its new group.

**Day groups.** The top-level tasks are grouped by day under the `── Tasks ──` header. Each group has its own
header row (`▾ Today · 2026-12-05  (3)`: label and the number of non-archived tasks), the tasks below it
sorted by priority (high first), then id; subtasks stay under their parent. Groups, in order: `Overdue` (not
done and planned before today), then the days in ascending order (`Today · 2026-12-05`, `Tomorrow · 2026-12-06`,
`Mon 2026-12-07` within the next 7 days, `2026-12-14` later; dates are always `YYYY-MM-DD`; a done task of a past day stays
under its own day, e.g. `Fri 2026-12-04`), and `No date` last. Empty groups are not shown. `h` / `l` / `Space` collapse /
expand a group header; past groups whose tasks are all done start collapsed. A new top-level task is planned
for today by default. The priority is shown as `!!!` (red), `!!` (yellow), `!` (cyan) before the title, and `Day:` /
`Priority:` are in the details panel. "Today" is the local date (via the `chrono` crate).

Days are written as: `today`, `tomorrow`, `YYYY-MM-DD`, `MM-DD` (this year, next year if already past),
`+N` / `-N` (days from today), a weekday (`mon`..`sun` or `monday`..`sunday`: the next such day, never today),
`none` (no day). They are stored in `tasks.json` as `"day": "YYYY-MM-DD"` and `"priority": "low|med|high"`
(left out when unset, so old files stay readable: a task without a day is in `No date`).

**Dependencies.** A top-level task can depend on other top-level tasks of the same project (not on itself, a
subtask or a task of another project; cycles such as A <- B <- A or longer are refused). It is **blocked** while
at least one of them is not done (a parent's status follows its subtasks; an archived dependency was done, a
deleted one is ignored). A blocked task cannot be assigned: `task #<id> is blocked by #<n> (not done yet)` (the
Assign popup, which does not even open, and the CLI/`task_prompt` path show it; a subtask of a blocked parent is
blocked too; tasks that are already assigned are not touched, and hook delivery does not change). Deleting a task
removes it from the others' dependencies.

- `D` on a top-level task opens a popup with the project's other non-archived top-level tasks (id, title, status);
  `j`/`k` move, `Space` ticks/unticks (the current dependencies are ticked), `Enter` saves, `Esc` cancels. A refused
  choice (cycle) keeps the popup open with the message. On a subtask: "use the parent task".
- The row of a blocked task shows a dim red ` ⛓ #3` after the title (` ⛓ #3+1`: the first open blocker and how many
  more). The details panel shows `Blocked by: #3 (todo), #5 (doing)`, `Depends on: #3 ✓` (done ones) and
  `Blocks: #7, #9` (the tasks that depend on this one).
- CLI: `agenthome task depends <id> [<on-id>...]` sets the full list (none: clears it); `task list` appends ` ⛓ #3`
  to blocked tasks, `task show` prints the `Blocked by:` / `Depends on:` / `Blocks:` lines (they are not part of the
  prompt the agent gets). Stored as `"blocked_by": [3, 5]` in `tasks.json` (left out when empty).

**Filter (`/`).** A one-line popup (prefilled with the current filter): `Enter` applies, an empty `Enter` clears,
`Esc` cancels; an invalid filter keeps the popup open with the error and does not change the current one. The
filter is not saved, applies to the Tasks section of every project tab (it stays when you switch tabs) and works
together with `v` (archived). The Tasks header then reads `── Tasks ──  (filter: <text>)`; day groups show only
the matching tasks (and count them), empty groups are hidden. A top-level task is listed if it or any of its
subtasks matches; under a task that matches itself all its subtasks are listed, otherwise only the matching ones.
Without a filter `Esc` quits as before; with one, `Esc` clears it (`Filter cleared`) instead, `q` always quits.

Space-separated terms, all must hold, case-insensitive:

| Term | Matches |
|---|---|
| `word` | the title or description contains it |
| `@name` | the assignee's id contains it |
| `!high` `!med` `!low` | the priority (a subtask: its parent's) |
| `is:open` | not done |
| `is:todo` `is:doing` `is:review` `is:merge` `is:done` | the (effective) status |
| `is:blocked` | blocked by an open dependency |
| `is:unassigned` | no assignee |

An unknown `is:` / `!` term is an error. Example: `@dev is:open !high login`.

**Time tracking.** Each task shows three numbers: `active` (time its agent was `working`), `waiting` (time it
was `blocked`, i.e. waiting for your approval or answer) and `elapsed` (from the first assignment to done, or to
now while open). The task row shows ` ⏱ 12m` (active; a parent task: the sum of its subtasks) after the title,
a day group header shows the group's sum (`Today · 2026-12-05  (3) ⏱ 1h20m`), the details panel has a
`Time: active 12m · waiting 3m · elapsed 1h20m` line, and `agenthome task list` / `task show` print the same.
If several agents worked on a task, their active times add up, so it can exceed the elapsed time.

It is measured by the agent's hooks (also with the TUI closed): every hook event writes `clock.json`
(`{"state", "ts"}`) next to the agent's `status` file and credits the time since the previous event to the agent's
`doing` (not archived) tasks. The 1st instance only (`~N` instances are not tracked). Time before a task's
assignment is not counted, and a gap between two events is capped at 30 minutes (a crashed agent does not collect
time). The running, not yet closed stretch is only written at the next hook event. Agents started before this
feature have no such hooks: restart them. The numbers are stored as `assigned_at`, `done_at` (unix seconds),
`active_secs`, `waiting_secs` in `tasks.json` (left out when unset). The TUI/CLI and a hook writing
`tasks.json` at the same moment can lose one update (no locking).

**Token usage.** Tokens (not dollars: prices change) are counted per task from the Claude Code transcript
(`.jsonl`) that the hook event points to (`transcript_path`). The details panel shows
`Tokens: out 12.3k · in 40.1k · cached 3.1M` under `Time:` (a parent task: with its subtasks), `task list` ends a
row with ` ◈ 12.3k` (output tokens) and `task show` prints the same `Tokens:` line (the agent's prompt does not).
`out` = output tokens, `in` = new input (fresh input plus cache writes), `cached` = input read from the prompt
cache. Each hook event reads only the new complete lines of the transcript (offset kept in `usage.json` next to
`status`; a new transcript starts at 0), counts each message once (by message id) and adds the sum to the agent's
`doing` (not archived) tasks; the 1st instance only. Messages from before a task's assignment are left out. If an
agent has several `doing` tasks at once, each gets the full sum (counted twice), and a message split across two
hook events can be counted twice. Hook-based, like the time: restart agents started before this feature.
The numbers are stored as `tokens_in`, `tokens_out`, `tokens_cached` in `tasks.json` (left out when 0).

After a new task is created, the assign popup opens right away (`Esc` leaves the task unassigned).

**Review.** An assigned agent does not tick its task off: it submits a result and the task goes to `review`
(`[?]`); you read it (`o`) and either approve it with `Space` (done) or send it back with `b`.

- The agent's prompt ends with: do NOT mark the task done yourself, submit a short Markdown summary (what you
  did, what to check, commits/files) with `agenthome task result <id> <<'EOF' ... EOF`. That command reads
  Markdown from stdin (a terminal is refused), adds a `# Result of task #<id>: <title>` heading unless the
  text starts with `#`, **overwrites** an older result (so an agent can resubmit), and sets the task to `review`
  (only a todo/doing/review leaf task that is not archived; `done_at` is not set). It prints
  `task #<id> result saved, moved to review`. `agenthome task done <id>` still works as before.
- The result lives in `~/.local/state/agenthome/tasks/<id>.md` (`$XDG_STATE_HOME`; a missing file just means
  no result). A task with a result shows a dim `▤` after its title, the details panel shows `Result: <path>`,
  and `agenthome task show <id>` prints `Result: <path>` (not part of the agent's prompt).
- `b` (send back): the task becomes `doing` again, `done_at` is cleared and it is marked "sent back" (`sent_back`
  in `tasks.json`, left out when false). If its agent is running it is told exactly like on assigning: the hook
  adds `This task was sent back for rework. Read your previous result with agenthome task show <id> ...` to the
  task text (then the flag is cleared), and an `idle`/`done` agent also gets the line
  `task #<id> was sent back for rework: <title>. Run agenthome task show <id> ...` typed into its tmux session
  (a `working`/`blocked` agent only gets the hook text). Without an assignee or a running agent only the status
  changes (`Task #<id> sent back (no running agent to notify)`). A task with subtasks: use a subtask.
- Time tracking only counts `doing`: time in `review` is not credited to `active`/`waiting` (it still shows in `elapsed`).

**Worktrees.** In the new/edit task popup `Tab` moves between title, description and the **separate worktree**
checkbox (`Space` toggles it, `Enter` saves). Such a task gets its own git worktree when it is first assigned:
`<repo>/../<repo>-wt/task-<id>` on a new branch `task-<id>` created from `main` (else `master`), so nothing needs
to be git-ignored. Only repo-level agents of a git repo qualify (otherwise: `Task #<id> needs a worktree: pick a
repo-level agent…` / `… is not a git repository…`). The agent's prompt names the worktree ("work ONLY in …"); a
stopped agent also gets it as `--add-dir`. The worktree is stored in `tasks.json` (`worktree`, `wt`; left out when unset).
- When the agent submits its result (`agenthome task result`) the task becomes `merge` (`[M]`, blue, `is:merge`)
  instead of `review`; `Enter`/`o` open the result like in review.
- `Space` on a `merge` task approves the merge: the task is `doing` again and the agent gets (like `b`: hook text, plus a
  typed line for an idle agent) the instructions to check out main in the repo, `git merge task-<id>` (resolving
  conflicts itself, or reporting back with `agenthome task result`), remove the worktree and branch, and run
  `agenthome task done <id>`. `b` sends it back for rework instead.
- `w` shows the diff `git diff main...task-<id>` in the open mode (own tmux session `<prefix>-diff-<id>`, run in the
  repo; default `git -c core.pager="less -R" diff --color=always`). The **Diff command** setting (`S`, `diff` in
  `prefs.json`) replaces it, e.g. `delta`, `lazygit`, `git difftool -d`: `{base}` / `{branch}` are replaced by the
  branch names, without them `base...branch` is appended (`git difftool {base} {branch}`). Words are split on spaces.
**Result viewer (`o`).** Terminal viewers run in their own tmux session `<prefix>-view-<id>` (shown in the bottom
pane like the editor; the session ends when you quit the viewer with `q`): `glow -p <file>`, `mdcat -p <file>`,
`bat --paging=always -l md <file>`, `less <file>`. Without the **Markdown viewer** setting (`S`) the first
installed one in this order is used. A configured command is run as its words plus the file (a bare `glow`,
`mdcat`, `bat` or `less` gets the switches above). GUI viewers (`typora`, `marktext`, `xdg-open`, `open`,
`apostrophe`, `ghostwriter`, and the GUI editors) start on their own (`Opened in <viewer>`). With none installed:
`No Markdown viewer found: set one in the settings (S)`.

**Archive.** A done top-level task (with subtasks: all done) can be archived; its subtasks are archived and
restored with it (subtasks alone cannot: archive the parent). Archived tasks are hidden, the Tasks header shows
`(N archived, v: show)`; with `v` they are listed dimmed, marked `▣` and with status `archived`. Archived tasks
cannot be assigned and are never delivered to agents. Reopening a task of an archived group with `Space` (undone) unarchives the whole group (the other subtasks stay done). The flag is stored as `"archived": true` in `tasks.json`.

**Assigning (`@`)** lists the project's agents (project-level and every repo's) and `+ New agent…`
(scope, type, name). The task becomes `doing` and its text (`Task #<id>: <title>`, description, parent, and a
request to report the result) is the agent's first prompt:

- stopped agent: started (not attached) with the task as first prompt;
- running agent: assigned and delivered, see below;
- new agent: created with the task text as its stored first prompt, so it gets the text again whenever it is
  restarted, and started (not attached).

**CLI (`agenthome task`)** works on `tasks.json` only (it does not read the config), so agents can use it:

```
agenthome task list [--project <name>] [--all]  # grouped by day (header line per group); #id [x|~|?| ] status  project  !!! title  (assignee); subtasks indented; --all: with archived
agenthome task archive <id>                # a done top-level task (and its subtasks)
agenthome task archive --done [--project <name>]  # every done task (all projects without --project)
agenthome task unarchive <id>
agenthome task done|doing|todo <id>        # a task with subtasks: error, its status follows its subtasks
agenthome task show <id>                   # the task text (title, description, parent, how to finish), time and the result file
agenthome task result <id> <<'EOF' ... EOF # submit the Markdown result (stdin) and move the task to review
agenthome task add <project> <title> [--description <text>] [--parent <id>] [--day <day>] [--priority <none|low|med|high>]  # day: today by default, ignored for subtasks
agenthome task move <id> <day>             # today, tomorrow, YYYY-MM-DD, MM-DD, +N, -N, mon..sun, none (top-level tasks)
agenthome task today <id>
agenthome task priority <id> <none|low|med|high>
agenthome task depends <id> [<on-id>...]   # what a top-level task depends on (full list; none: clears); list shows ` ⛓ #3` on blocked tasks
```

An assigned agent's prompt tells it to run `agenthome task result <id>` with a Markdown summary when finished
(see Review above), so the task goes to review and you approve it (the TUI reloads the file). `Bash(agenthome task:*)` is pre-approved in the generated agent settings, so
no confirmation is needed; `agenthome` must be on the `PATH` in the agent's environment.

**Delivery to a running agent.** The task is stored as not yet delivered. The agent's hook (`UserPromptSubmit`
and `PostToolUse` only) injects the text as additional context at its next event and marks the task delivered.
Additionally, if the agent is `idle` or `done`, AgentHome types one line into its tmux session
(`task #<id> was assigned to you: <title>. Run agenthome task show <id> ...`) and presses Enter, so it starts
right away. A `working` or `blocked` agent gets no keystrokes (they could answer an approval prompt); it sees the
task at its next step. `agenthome task show <id>` prints the task text and is the fallback if the hook does not
deliver. Only the first instance of an agent (not `~N`) receives tasks. Hooks are generated at launch, so restart
an agent that was started before this feature.

## Instances

An agent can have several instances running (`n` in the TUI, or `agenthome spawn`). Instances
share the same role/MCP/skill setup and run in their own tmux session (`…-dev~2`) with their own
status file; they appear under the agent in the project tab, and you can attach to, stop or
restart them the same way. The config does not change; instances are read from the running tmux sessions
and from the state dirs of stopped instances that have a saved session (see Session persistence).

## Session persistence

AgentHome saves each agent's Claude Code session, so the conversation survives a stop or a machine
reboot.

- **What saves it:** the hooks (every event except `SessionEnd`) write `session.json`
  (`{"session_id", "transcript_path"}`) next to the `status` file, in the instance's state dir under
  `~/.local/state/agenthome/` (not `/tmp`). It is rewritten only when the session changes (e.g. after `/clear`)
  and, unlike `status`/`info.json`/`clock.json`/`usage.json`, it is **not** deleted when the agent is restarted.
- **When it resumes:** every launch path (`s`, `Enter`, `r`, task assignment to a stopped agent,
  MCP `create_agent`, `agenthome start`) adds `--resume <session_id>` when a saved session exists and its
  transcript file still exists (`transcript_path`, or `~/.claude/projects/*/<session_id>.jsonl` when none is
  stored; `$CLAUDE_CONFIG_DIR` is honoured). `--settings`, `--append-system-prompt`, `--mcp-config` etc. are
  regenerated as usual, so `r` re-reads the config and keeps the conversation. Without a saved session or
  transcript the agent starts a fresh conversation.
- **Fresh start:** `F` in the TUI (asks `y/n` if the agent is running, then restarts it) or
  `agenthome start <id> --fresh` forgets the saved session and starts a new conversation.
- **Display:** a stopped agent or instance with a resumable session shows a dim cyan `resume` instead of
  `stopped`; Details shows `Session: <first 8 chars> (resumable)`; `agenthome list` prints `stopped resume`;
  MCP `list_agents` / `agent_status` print `stopped (resumable)`.
- **Instances (`~2`, `~3`):** a stopped instance with a saved session stays in the tree as `resume`
  (`Enter`/`s`/`r` resume it). `d` on a running instance stops it (its saved session is kept, so the row stays
  as `resume`); `d` on a stopped instance asks `Forget saved session of '<id>'? (y/n)`, deletes its state dir
  and the row disappears. `n` / `agenthome spawn` always start a fresh conversation, on the lowest number that
  is neither running nor saved.
- **First prompt:** the first prompt stored in `agents.json` is only sent on a fresh start; when resuming it is
  left out (the conversation already contains it). A task assigned to a *stopped* agent is still sent when
  resuming: `claude --resume <id> -- "<task>"`.
- **Deleting an agent** (`d`, `agenthome rm`, MCP `delete_agent`) also deletes its saved sessions and the files
  AgentHome created in its state dir and in those of its `~N` instances; it never removes other agents' dirs.
- **Not done:** no automatic restore when the TUI starts and no "restore everything" key: resuming is per
  agent, on demand. It relies on Claude Code's `--resume` (no `--fork-session`). Agents started with hooks from
  before this feature only get their session saved after a restart (the hook is written at launch).

## Status indicators

At launch the agent gets a few AgentHome hooks alongside its own hooks (`SessionStart`,
`UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`). These call the hidden
`agenthome hook <file>` command, which writes the state to the `status` file:

| Mark | State | When |
|---|---|---|
| `!` | blocked | permission request, `AskUserQuestion` |
| `●` | working | prompt sent, tool use |
| `✓` | done | the response finished (`Stop`) |
| `○` green | idle | started, no prompt received yet |
| `○` gray | stopped | no tmux session |

Project and repo rows show the most important state among their children (blocked > working > done).
After an Esc interrupt there is no `Stop` event; the TUI notices the `[Request interrupted by user]`
marker in the transcript (checked every refresh) and switches the agent to "idle".

When an agent becomes **blocked** (permission request, `AskUserQuestion`) or **done** (`Stop`), the hook also
sends a desktop notification via `notify-send` (`AgentHome: <agent>`, with the question or the first line of the
last answer). Only on a state change, so one question gives one notice; nothing happens if `notify-send` is missing.

The same hooks also write an `info.json` next to the `status` file. In the tree, a running agent's
row shows its task (first line of the last prompt) and, dimmed after ` · `, its current activity
(the in-progress `TodoWrite` item, or the tool in use such as `Bash: cargo test` or `Edit app.rs`);
the activity clears on `Stop`. Both also appear in the Details panel. The file is deleted when the
agent is (re)started. Repo rows show only the repo's folder name; the full path is in Details.

Generated files live in `~/.local/state/agenthome/<project>/<repo>/<agent>/` (`<project>/<agent>/` for project-level agents) (`$XDG_STATE_HOME`), regenerated on
every launch. The skill plugin is named `agenthome-<agent>`, so skills
appear in Claude Code as `agenthome-<agent>:<skill>`.

## Development

```sh
cargo test
cargo clippy
```

Modules: `config.rs` (config + validation), `prefs.rs` (prefs.json, headroom detection), `launch.rs` (file generation, claude command,
start/stop), `tasks.rs` (tasks.json, task logic), `tmux.rs`, `editor.rs`, `app.rs` (state, keys), `ui.rs` (rendering).
